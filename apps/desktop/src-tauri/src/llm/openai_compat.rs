use super::traits::{
    ChatResponse, Message, MessageRole, ModelInfo, StreamDelta, ToolCall, ToolCallFunction,
    ToolDefinition, Usage,
};
use super::ProviderRefusal;
use crate::model_catalog::ReasoningEffort;
use reqwest::{header::RETRY_AFTER, Client, StatusCode};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use tokio::time::{sleep, Duration};

pub(super) const MAX_CHAT_ATTEMPTS: u8 = 4;
// A provider hint is a minimum, never a value to truncate. Longer waits
// defer to the user instead of retrying early; the host still bounds the
// complete turn and drops this future promptly on Stop.
const MAX_AUTOMATIC_RETRY_DELAY: Duration = Duration::from_secs(120);

/// The provider already consumed its bounded retry policy, or continuing
/// would violate its wait hint / replay streamed output. The host must not
/// add an immediate plain-request fallback on top of this decision.
#[derive(Debug)]
pub(crate) struct ProviderRetryStopped(String);

impl std::fmt::Display for ProviderRetryStopped {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for ProviderRetryStopped {}

impl ProviderRetryStopped {
    pub(crate) fn new(provider: &str, detail: &str, reason: &str, api_key: Option<&str>) -> Self {
        let detail = super::redact::bounded(detail, api_key, MAX_ERROR_DETAIL_CHARS);
        let detail = detail.trim_end().trim_end_matches('.');
        Self(format!("{provider} API error: {detail}. {reason}"))
    }

    /// A stop whose adapter already wrote the whole sentence, credentials
    /// scrubbed.
    pub(super) fn verbatim(text: &str) -> Self {
        Self(text.to_string())
    }
}

/// The error a provider's rejected request ends with, for every adapter. A
/// [`ProviderRefusal`] stops typed, so the host sends no plain-request
/// fallback, with copy naming its action; anything else is the provider's
/// own reason. Billing outranks the status and keeps the marker the host's
/// text check ([`super::is_permanent_billing_error`]) reads: a body's
/// `code:`, or for a 402 whose body names neither code nor phrase, the
/// status text.
pub(super) fn provider_http_error(
    provider: &str,
    surface: RequestSurface,
    status: StatusCode,
    error_text: &str,
    api_key: Option<&str>,
) -> Box<dyn std::error::Error + Send + Sync> {
    let Some(refusal) = ProviderRefusal::classify(status, error_text) else {
        let detail = http_error_detail(status, error_text, api_key);
        return format!("{provider} API error: {detail}").into();
    };
    let detail = match refusal {
        ProviderRefusal::Billing => {
            let detail = http_error_detail(status, error_text, api_key);
            if status == StatusCode::PAYMENT_REQUIRED && !super::is_permanent_billing_error(&detail)
            {
                format!("Payment Required: {detail}")
            } else {
                detail
            }
        }
        // Access denials can say "model unavailable" without describing
        // overload. Retain their actual reason instead of retry copy.
        ProviderRefusal::InvalidKey | ProviderRefusal::Permission => {
            super::parse_structured(error_text)
                .and_then(|body| super::error_message(&body).map(str::to_owned))
                .unwrap_or_else(|| http_error_detail(status, error_text, api_key))
        }
    };
    ProviderRetryStopped::new(provider, &detail, surface.refusal_reason(refusal), api_key).into()
}

/// Error pages from proxies/providers are diagnostics, not assistant prose.
/// Preserve the real status without echoing arbitrary HTML into a handoff.
fn http_error_detail(status: StatusCode, body: &str, api_key: Option<&str>) -> String {
    let prefix = body.trim_start().as_bytes();
    if [b"<!doctype html".as_slice(), b"<html".as_slice()]
        .iter()
        .any(|tag| {
            prefix
                .get(..tag.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(tag))
        })
    {
        return format!(
            "HTTP {}: the provider returned an HTML error page instead of a valid API response.",
            status.as_u16()
        );
    }
    super::extract_error_message(body, api_key)
}

/// Which request a provider error ended. The host may follow a failed
/// streamed request with a plain one; a plain request has no such fallback,
/// so only streamed copy may say it withheld one. Every stop GlassWork did
/// not retry says "GlassWork did not retry": the frontend's
/// `friendlyRunError` keeps such copy verbatim instead of claiming a retry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RequestSurface {
    Streamed,
    Plain,
}

impl RequestSurface {
    /// The billing stop: the account behind the key needs credit, quota or a
    /// higher spend limit.
    pub(crate) fn account_action_reason(self) -> &'static str {
        match self {
            Self::Streamed => "The provider account needs credit, quota or a higher spend limit before this request can run. Add credit, raise the spend limit or check billing at the provider, or choose another model. GlassWork did not retry or send a plain-request fallback.",
            // A plain stop reaches the run through the loop's billing
            // message, which caps this detail and states its own next step.
            Self::Plain => "The provider account needs credit, quota or a higher spend limit before this request can run. GlassWork did not retry.",
        }
    }

    /// The stop copy for each [`ProviderRefusal`]: billing, a key the
    /// provider did not accept, or a key without access.
    pub(crate) fn refusal_reason(self, refusal: ProviderRefusal) -> &'static str {
        match (refusal, self) {
            (ProviderRefusal::Billing, _) => self.account_action_reason(),
            (ProviderRefusal::InvalidKey, Self::Streamed) => "The provider did not accept the API key. Check the key in Settings > Models, or choose another model. GlassWork did not retry or send a plain-request fallback.",
            (ProviderRefusal::InvalidKey, Self::Plain) => "The provider did not accept the API key. Check the key in Settings > Models, or choose another model. GlassWork did not retry.",
            (ProviderRefusal::Permission, Self::Streamed) => "The provider refused this API key access to the request. Check the key's access at the provider, or choose another model. GlassWork did not retry or send a plain-request fallback.",
            (ProviderRefusal::Permission, Self::Plain) => "The provider refused this API key access to the request. Check the key's access at the provider, or choose another model. GlassWork did not retry.",
        }
    }

    /// Every attempt in the budget met a rate limit.
    fn rate_limit_exhausted_reason(self) -> &'static str {
        match self {
            Self::Streamed => "The rate-limit retry budget is exhausted. Wait for the provider limit to reset before trying again; no plain-request fallback was sent.",
            Self::Plain => "The rate-limit retry budget is exhausted. Wait for the provider limit to reset before trying again.",
        }
    }
}

/// The phrase each refusal's stop copy carries, and only it.
#[cfg(test)]
pub(crate) const BILLING_COPY: &str = "needs credit, quota or a higher spend limit";
#[cfg(test)]
pub(crate) const INVALID_KEY_COPY: &str = "did not accept the API key";
#[cfg(test)]
pub(crate) const PERMISSION_COPY: &str = "refused this API key access";

/// Bound on provider error detail carried into a terminal run message.
pub(super) const MAX_ERROR_DETAIL_CHARS: usize = 800;

/// Which assistant reasoning fields a provider's tool protocol accepts back.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ReasoningReplay {
    None,
    CurrentTurn,
    AllTurns,
}

/// Configuration for an OpenAI-compatible provider
#[derive(Clone)]
pub struct ProviderConfig {
    pub id: String,
    pub name: String,
    pub default_base_url: String,
    pub auth_header: String,
    pub auth_prefix: String,
    pub default_models: Vec<ModelInfo>,
    pub extra_headers: Vec<(String, String)>,
    pub requires_api_key: bool,
    pub tool_schema_format: super::tool_schema::ToolSchemaFormat,
    pub(super) reasoning_replay: ReasoningReplay,
}

/// The refusal for a call made without the API key its provider needs. The
/// managed route's credential is a GlassWork account this build does not
/// ship (`commands::cloud::ACCOUNT_SERVICE_ENABLED`), so its refusal says
/// what the user can do instead and names no service they cannot use.
pub(super) fn missing_api_key_error(config: &ProviderConfig) -> String {
    if crate::llm::is_managed_provider(&config.id) {
        "No model provider is connected. Connect your ChatGPT plan or add a provider API key in Settings > Models, or choose a local model.".to_string()
    } else {
        format!("API key required for {}", config.name)
    }
}

/// A reusable adapter for any OpenAI-compatible API. The OpenAI Responses
/// surface (`super::openai_responses`) shares this struct's client, config,
/// and retry plumbing, hence the `pub(super)` visibility on both.
#[derive(Clone)]
pub struct OpenAiCompatibleAdapter {
    pub(super) client: Client,
    pub(super) config: ProviderConfig,
    /// The chosen level for this copy's requests (`LlmManager::with_effort`).
    pub(super) effort: Option<ReasoningEffort>,
}

// --- Request/Response types ---

#[derive(Serialize)]
struct OaiRequest {
    model: String,
    messages: Vec<OaiMessage>,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream_options: Option<OaiStreamOptions>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<OaiTool>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<&'static str>,
}

#[derive(Serialize)]
struct OaiStreamOptions {
    include_usage: bool,
}

#[derive(Serialize, Deserialize, Debug)]
struct OaiMessage {
    role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    content: Option<OaiRequestContent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_calls: Option<Vec<OaiToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reasoning_content: Option<String>,
}

/// Request-side message content: a plain string (the historical wire format)
/// or an array of parts when images are attached. Distinct from
/// `OaiMessageContent`, which parses provider responses.
#[derive(Serialize, Deserialize, Debug)]
#[serde(untagged)]
enum OaiRequestContent {
    Text(String),
    Parts(Vec<OaiRequestPart>),
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(tag = "type")]
enum OaiRequestPart {
    #[serde(rename = "text")]
    Text { text: String },
    #[serde(rename = "image_url")]
    ImageUrl { image_url: OaiImageUrl },
}

#[derive(Serialize, Deserialize, Debug)]
struct OaiImageUrl {
    url: String,
}

fn image_part(image: &super::traits::ImageContent) -> OaiRequestPart {
    OaiRequestPart::ImageUrl {
        image_url: OaiImageUrl {
            url: format!("data:{};base64,{}", image.media_type, image.data),
        },
    }
}

impl OaiRequestContent {
    /// Short human-readable form for debug logging.
    fn preview(&self) -> String {
        match self {
            Self::Text(text) if text.len() > 100 => format!("{}...", &text[..100]),
            Self::Text(text) => text.clone(),
            Self::Parts(parts) => format!("[{} content part(s)]", parts.len()),
        }
    }
}

#[derive(Serialize, Deserialize, Debug)]
struct OaiTool {
    #[serde(rename = "type")]
    tool_type: String,
    function: OaiFunction,
}

#[derive(Serialize, Deserialize, Debug)]
struct OaiFunction {
    name: String,
    description: String,
    parameters: serde_json::Value,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
struct OaiToolCall {
    id: String,
    #[serde(rename = "type")]
    call_type: String,
    function: OaiToolCallFunction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    extra_content: Option<serde_json::Value>,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
struct OaiToolCallFunction {
    name: String,
    arguments: String,
}

#[derive(Deserialize, Debug)]
struct OaiResponse {
    choices: Vec<OaiChoice>,
    model: String,
    usage: Option<OaiUsage>,
}

#[derive(Deserialize, Debug)]
struct OaiChoice {
    message: OaiResponseMessage,
    #[serde(default, alias = "finishReason")]
    finish_reason: Option<String>,
    #[serde(default, alias = "finishMessage")]
    finish_message: Option<String>,
}

#[derive(Deserialize, Debug)]
struct OaiResponseMessage {
    refusal: Option<String>,
    content: Option<OaiMessageContent>,
    tool_calls: Option<Vec<OaiToolCall>>,
    #[serde(default)]
    reasoning_content: Option<String>,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(untagged)]
enum OaiMessageContent {
    Text(String),
    Parts(Vec<OaiContentPart>),
}

#[derive(Deserialize, Debug, Clone)]
struct OaiContentPart {
    #[serde(default)]
    text: Option<String>,
}

impl OaiMessageContent {
    fn to_text(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Parts(parts) => parts
                .iter()
                .filter_map(|part| part.text.as_deref())
                .collect::<Vec<_>>()
                .join(""),
        }
    }
}

fn non_empty_str(value: &str) -> Option<&str> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

/// The first string under `key`, anywhere in an error body, that `parse`
/// reads as a wait.
fn find_retry_hint(
    value: &serde_json::Value,
    key: &str,
    parse: fn(&str) -> Option<Duration>,
) -> Option<Duration> {
    match value {
        serde_json::Value::Object(map) => map
            .get(key)
            .and_then(|hint| hint.as_str())
            .and_then(parse)
            .or_else(|| {
                map.values()
                    .find_map(|value| find_retry_hint(value, key, parse))
            }),
        serde_json::Value::Array(items) => items
            .iter()
            .find_map(|value| find_retry_hint(value, key, parse)),
        _ => None,
    }
}

fn parse_retry_delay(value: &str) -> Option<Duration> {
    let seconds = value.trim().strip_suffix('s')?.parse::<f64>().ok()?;
    seconds_to_duration(seconds)
}

fn seconds_to_duration(seconds: f64) -> Option<Duration> {
    if seconds.is_sign_negative() || !seconds.is_finite() {
        return None;
    }
    Some(Duration::from_millis((seconds * 1000.0).round() as u64))
}

/// OpenAI states a rate limit's wait only in its message prose: "Please
/// try again in 4.813s." (also "250ms", "1m30s"). The hint is a floor for
/// the backoff, never an error kind, so a miss only falls back to the
/// fixed schedule.
fn parse_try_again_in(message: &str) -> Option<Duration> {
    const PHRASE: &str = "try again in ";
    let start = message.to_ascii_lowercase().find(PHRASE)? + PHRASE.len();
    let token = message[start..]
        .split_whitespace()
        .next()?
        .trim_end_matches(['.', ',', ';']);
    let mut seconds = 0.0;
    let mut rest = token;
    while !rest.is_empty() {
        let number_end = rest
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(rest.len());
        let unit_end = rest[number_end..]
            .find(|c: char| !c.is_ascii_alphabetic())
            .map_or(rest.len(), |end| number_end + end);
        let number = rest[..number_end].parse::<f64>().ok()?;
        seconds += number
            * match &rest[number_end..unit_end] {
                "ms" => 0.001,
                "s" => 1.0,
                "m" => 60.0,
                "h" => 3600.0,
                _ => return None,
            };
        rest = &rest[unit_end..];
    }
    seconds_to_duration(seconds)
}

#[derive(Deserialize, Debug)]
struct OaiUsage {
    prompt_tokens: u32,
    completion_tokens: u32,
    total_tokens: u32,
    /// Raw, so a dialect's odd shape here costs only the cache figure, not
    /// the chunk or response that carries the usage.
    #[serde(default)]
    prompt_tokens_details: Option<serde_json::Value>,
}

fn usage_from_oai(usage: OaiUsage) -> Usage {
    Usage {
        prompt_tokens: usage.prompt_tokens,
        completion_tokens: usage.completion_tokens,
        total_tokens: usage.total_tokens,
        cached_prompt_tokens: usage
            .prompt_tokens_details
            .as_ref()
            .and_then(|details| details.get("cached_tokens"))
            .and_then(serde_json::Value::as_u64)
            .map(|value| value as u32),
        cache_write_prompt_tokens: None,
    }
}

#[derive(Deserialize)]
struct OaiModelsResponse {
    data: Vec<OaiModel>,
}

#[derive(Deserialize)]
struct OaiModel {
    id: String,
    // OpenRouter-style metadata; absent from plain OpenAI responses.
    #[serde(default)]
    architecture: Option<OaiModelArchitecture>,
}

#[derive(Deserialize)]
struct OaiModelArchitecture {
    #[serde(default)]
    input_modalities: Vec<String>,
}

/// `Some(bool)` when the provider reported input modalities; `None` when it
/// did not say (plain OpenAI-style `/models` entries).
fn vision_support_from_oai(model: &OaiModel) -> Option<bool> {
    model
        .architecture
        .as_ref()
        .map(|arch| arch.input_modalities.iter().any(|m| m == "image"))
}

#[derive(Deserialize)]
struct OaiStreamChunk {
    error: Option<serde_json::Value>,
    #[serde(default)]
    choices: Vec<OaiStreamChoice>,
    #[serde(default)]
    model: Option<String>,
    /// Many gateways (OpenRouter and friends) attach usage to the final
    /// chunk without an opt-in; absent elsewhere.
    #[serde(default)]
    usage: Option<OaiUsage>,
}

#[derive(Deserialize)]
struct OaiStreamChoice {
    #[serde(default)]
    finish_reason: Option<String>,
    delta: OaiStreamDelta,
}

#[derive(Deserialize)]
struct OaiStreamDelta {
    refusal: Option<String>,
    content: Option<String>,
    /// Reasoning-model thinking text, Z.ai/DeepSeek dialect.
    #[serde(default)]
    reasoning_content: Option<String>,
    /// Reasoning-model thinking text, OpenRouter dialect.
    #[serde(default)]
    reasoning: Option<String>,
    #[serde(default)]
    tool_calls: Option<Vec<OaiStreamToolCallDelta>>,
}

/// One fragment of a streamed tool call: `id`/`name` arrive on the first
/// fragment for an index; `arguments` accumulates across fragments.
#[derive(Deserialize)]
struct OaiStreamToolCallDelta {
    #[serde(default)]
    index: Option<usize>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    function: Option<OaiStreamToolCallFunctionDelta>,
    #[serde(default)]
    extra_content: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct OaiStreamToolCallFunctionDelta {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

/// Fold one streamed choice delta into the accumulating response state,
/// forwarding kind-tagged fragments to `on_delta`. Reasoning text stays
/// separate from `content`; supported providers replay it as protocol state.
/// A tool call's pending
/// notification fires exactly once, when its name first arrives. Split
/// from `chat_streamed` so the fan-out is unit-testable.
fn apply_stream_delta(
    delta: &OaiStreamDelta,
    content: &mut String,
    tool_calls: &mut Vec<OaiToolCall>,
    reasoning_content: &mut Option<String>,
    on_delta: &mut (dyn for<'a> FnMut(StreamDelta<'a>) + Send),
) {
    if let Some(text) = &delta.reasoning_content {
        reasoning_content
            .get_or_insert_with(String::new)
            .push_str(text);
    }
    for text in [
        delta.reasoning_content.as_deref(),
        delta.reasoning.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        if !text.is_empty() {
            on_delta(StreamDelta::Reasoning(text));
        }
    }
    if let Some(text) = delta.content.as_deref() {
        if !text.is_empty() {
            content.push_str(text);
            on_delta(StreamDelta::Answer(text));
        }
    }
    for fragment in delta.tool_calls.as_deref().unwrap_or(&[]) {
        // Gemini may omit index and send complete parallel calls. A fresh id
        // starts a call; a repeated id or index resumes that call's fragments.
        let index = fragment.index.unwrap_or_else(|| {
            fragment
                .id
                .as_deref()
                .filter(|id| !id.is_empty())
                .map_or_else(
                    || tool_calls.len().saturating_sub(1),
                    |id| {
                        tool_calls
                            .iter()
                            .position(|call| call.id == id)
                            .unwrap_or(tool_calls.len())
                    },
                )
        });
        while tool_calls.len() <= index {
            tool_calls.push(OaiToolCall {
                id: String::new(),
                call_type: "function".to_string(),
                extra_content: None,
                function: OaiToolCallFunction {
                    name: String::new(),
                    arguments: String::new(),
                },
            });
        }
        let call = &mut tool_calls[index];
        if let Some(extra) = &fragment.extra_content {
            call.extra_content = Some(extra.clone());
        }
        if let Some(id) = fragment.id.as_deref().filter(|value| !value.is_empty()) {
            call.id = id.to_string();
        }
        if let Some(function) = &fragment.function {
            if let Some(name) = function.name.as_deref().filter(|v| !v.is_empty()) {
                if call.function.name.is_empty() {
                    on_delta(StreamDelta::ToolCallPending(name));
                }
                call.function.name = name.to_string();
            }
            if let Some(arguments) = function.arguments.as_deref().filter(|v| !v.is_empty()) {
                call.function.arguments.push_str(arguments);
                on_delta(StreamDelta::ToolCallArguments(arguments));
            }
        }
    }
}

// OpenAI-compatible providers may attach opaque reasoning state to a tool call
// (Gemini's extra_content.google.thought_signature). Keep the whole envelope.
// https://ai.google.dev/gemini-api/docs/generate-content/thought-signatures#openai
const TOOL_CALL_DETAIL_TYPE: &str = "openai_compat_tool_call";
const REASONING_DETAIL_TYPE: &str = "openai_compat_reasoning_content";

// Z.ai interleaved tool thinking and Kimi preserved thinking require exact replay.
// https://docs.z.ai/guides/capabilities/thinking-mode
// https://platform.kimi.ai/docs/guide/use-thinking-models
fn response_details(
    provider: &str,
    model: &str,
    calls: &[OaiToolCall],
    reasoning_content: Option<&str>,
) -> Option<Vec<serde_json::Value>> {
    let mut details = tool_call_details(provider, model, calls).unwrap_or_default();
    if let Some(reasoning) = reasoning_content {
        details.push(serde_json::json!({
            "type": REASONING_DETAIL_TYPE,
            "provider": provider,
            "model": model,
            "reasoning_content": reasoning,
        }));
    }
    (!details.is_empty()).then_some(details)
}

fn tool_call_details(
    provider: &str,
    model: &str,
    calls: &[OaiToolCall],
) -> Option<Vec<serde_json::Value>> {
    let details: Vec<_> = calls
        .iter()
        .filter_map(|call| {
            call.extra_content.as_ref().map(|extra| {
                serde_json::json!({
                    "type": TOOL_CALL_DETAIL_TYPE,
                    "provider": provider,
                    "model": model,
                    "tool_call_id": call.id,
                    "extra_content": extra,
                })
            })
        })
        .collect();
    (!details.is_empty()).then_some(details)
}

/// Dialects that follow OpenAI's `stream_options.include_usage` opt-in:
/// they omit usage from streamed responses unless asked, so skipping the
/// opt-in would freeze the context meter and drop `model_usage` ledger
/// rows. Gateways that attach usage to the final chunk unprompted — and
/// strict providers that reject unknown fields — stay off this list so
/// their requests are unchanged.
fn streamed_usage_requires_opt_in(provider_id: &str) -> bool {
    matches!(
        provider_id,
        "openai"
            | "groq"
            | "deepseek"
            | "mistral"
            | "openrouter"
            | "glasswork_pro"
            | "glasswork_cloud"
    )
}

/// Enforce the OpenAI-dialect message contract: every id an assistant
/// message declares in `tool_calls` must be answered by a `tool` message in
/// the unbroken run that follows it. Any other role in that run ends the run,
/// and the provider treats the remaining ids as unanswered — a 400 that kills
/// the run after the tools already did their work.
///
/// Checked on the converted messages (not on `history`) because the break
/// this catches is introduced by conversion, not by the agent loop.
fn validate_tool_call_adjacency(messages: &[OaiMessage]) -> Result<(), String> {
    for (index, message) in messages.iter().enumerate() {
        let Some(calls) = message
            .tool_calls
            .as_ref()
            .filter(|calls| !calls.is_empty())
        else {
            continue;
        };
        let mut unanswered: Vec<&str> = calls.iter().map(|call| call.id.as_str()).collect();
        let mut interrupted_by: Option<&str> = None;
        for following in &messages[index + 1..] {
            if following.role != "tool" {
                interrupted_by = Some(following.role.as_str());
                break;
            }
            if let Some(id) = following.tool_call_id.as_deref() {
                unanswered.retain(|pending| *pending != id);
            }
        }
        if !unanswered.is_empty() {
            return Err(format!(
                "internal: message {index} declares tool_calls that no adjacent tool message \
                 answers: {} (run ended by {}). The provider would reject this request.",
                unanswered.join(", "),
                interrupted_by.unwrap_or("end of conversation"),
            ));
        }
    }
    Ok(())
}

impl OpenAiCompatibleAdapter {
    pub fn new(config: ProviderConfig) -> Self {
        Self {
            client: super::transport_error::chat_client(),
            config,
            effort: None,
        }
    }

    /// The chosen level, if this provider takes it for `model`. Asked per
    /// model because an overloaded model can fall back to another one.
    pub(super) fn effort_for(&self, model: &str) -> Option<ReasoningEffort> {
        crate::model_catalog::accepted_effort(&self.config.id, model, self.effort)
    }

    fn convert_role(role: &MessageRole) -> &'static str {
        match role {
            MessageRole::System => "system",
            MessageRole::User => "user",
            MessageRole::Assistant => "assistant",
            MessageRole::Tool => "tool",
        }
    }

    /// Convert history, then check the wire order the provider will police.
    /// Every request path goes through here so an ordering bug fails locally
    /// with a precise message instead of as a provider 400 mid-run.
    fn checked_messages(
        &self,
        model: &str,
        messages: &[Message],
    ) -> Result<Vec<OaiMessage>, String> {
        let mut converted = Self::convert_messages(messages, &self.config.id, model);
        // Synthetic image messages shift wire indices, so select reasoning while
        // walking assistant messages in the same order as their source history.
        // The current turn starts at the last message the USER wrote; a host
        // reminder rides the user role on the wire but continues that turn.
        let last_user = messages
            .iter()
            .rposition(|m| matches!(m.role, MessageRole::User) && !m.host_authored);
        let mut assistants = messages
            .iter()
            .enumerate()
            .filter(|(_, m)| matches!(m.role, MessageRole::Assistant));
        for wire in converted.iter_mut().filter(|m| m.role == "assistant") {
            let Some((index, original)) = assistants.next() else {
                break;
            };
            let replay = match self.config.reasoning_replay {
                ReasoningReplay::None => false,
                ReasoningReplay::CurrentTurn => last_user.is_none_or(|last| index > last),
                ReasoningReplay::AllTurns => true,
            };
            if replay {
                wire.reasoning_content = original
                    .reasoning_details
                    .as_deref()
                    .unwrap_or(&[])
                    .iter()
                    .find(|detail| {
                        detail["type"] == REASONING_DETAIL_TYPE
                            && detail["provider"] == self.config.id
                            && detail["model"] == model
                    })
                    .and_then(|detail| detail["reasoning_content"].as_str())
                    .map(str::to_owned);
            }
        }
        validate_tool_call_adjacency(&converted)?;
        Ok(converted)
    }

    fn convert_messages(messages: &[Message], provider: &str, model: &str) -> Vec<OaiMessage> {
        let mut result = Vec::with_capacity(messages.len());
        // Image-bearing tool results become a synthetic user message (the
        // `tool` role takes text only). That message may NOT land between
        // two tool replies to the same assistant turn: OpenAI-dialect
        // providers require the tool replies to follow their assistant
        // message unbroken, and Moonshot rejects the whole request for the
        // ids after the break. So images queue here and flush once the run
        // of tool replies ends.
        let mut pending_images: Vec<OaiMessage> = Vec::new();
        for m in messages {
            if !matches!(m.role, MessageRole::Tool) {
                result.append(&mut pending_images);
            }
            let tool_calls = m.tool_calls.as_ref().map(|tcs| {
                tcs.iter()
                    .map(|tc| OaiToolCall {
                        id: tc.id.clone(),
                        call_type: "function".to_string(),
                        // Bind state to its original assistant turn and call,
                        // including when providers reuse ids in later turns.
                        extra_content: m
                            .reasoning_details
                            .iter()
                            .flatten()
                            .find(|detail| {
                                detail["type"] == TOOL_CALL_DETAIL_TYPE
                                    && detail["provider"] == provider
                                    && detail["model"] == model
                                    && detail["tool_call_id"] == tc.id
                            })
                            .and_then(|detail| detail.get("extra_content"))
                            .cloned(),
                        function: OaiToolCallFunction {
                            name: tc.function.name.clone(),
                            arguments: tc.function.arguments.clone(),
                        },
                    })
                    .collect()
            });

            let images = m.images.as_deref().unwrap_or(&[]);

            // Google Gemini requires content to be present (even empty) on assistant
            // messages that have tool_calls, and tool result messages need name set.
            let content = if matches!(m.role, MessageRole::User) && !images.is_empty() {
                let mut parts = Vec::new();
                if !m.content.is_empty() {
                    parts.push(OaiRequestPart::Text {
                        text: m.content.clone(),
                    });
                }
                parts.extend(images.iter().map(image_part));
                Some(OaiRequestContent::Parts(parts))
            } else if m.content.is_empty() && tool_calls.is_some() {
                // Assistant with tool calls — send empty string, not null
                Some(OaiRequestContent::Text(String::new()))
            } else if m.content.is_empty() {
                // Never omit the content field: strict providers (e.g. NVIDIA)
                // reject messages without it — empty tool results included.
                Some(OaiRequestContent::Text(String::new()))
            } else {
                Some(OaiRequestContent::Text(m.content.clone()))
            };

            result.push(OaiMessage {
                role: Self::convert_role(&m.role).to_string(),
                content,
                tool_calls,
                tool_call_id: m.tool_call_id.clone(),
                name: m.name.clone(),
                reasoning_content: None,
            });

            // The tool role only accepts text, so image-bearing tool results
            // are carried by a synthetic user message. It names the tool call
            // it belongs to, so a parallel batch stays unambiguous even
            // though the images land after the last tool reply.
            if matches!(m.role, MessageRole::Tool) && !images.is_empty() {
                let tool_call_id = m.tool_call_id.as_deref().unwrap_or_default();
                let mut parts = vec![OaiRequestPart::Text {
                    text: format!("Rendered image output from tool call {tool_call_id}:"),
                }];
                parts.extend(images.iter().map(image_part));
                pending_images.push(OaiMessage {
                    role: "user".to_string(),
                    content: Some(OaiRequestContent::Parts(parts)),
                    tool_calls: None,
                    tool_call_id: None,
                    name: None,
                    reasoning_content: None,
                });
            }
        }
        result.append(&mut pending_images);
        result
    }

    fn convert_tools(
        &self,
        model: &str,
        tools: Option<&[ToolDefinition]>,
    ) -> Result<Option<Vec<OaiTool>>, String> {
        let schema_format = super::providers::tool_schema_format(&self.config, model);
        tools
            .map(|tools| {
                tools
                    .iter()
                    .map(|tool| {
                        Ok(OaiTool {
                            tool_type: "function".to_string(),
                            function: OaiFunction {
                                name: tool.name.clone(),
                                description: tool.description.clone(),
                                parameters: schema_format.prepare(&tool.parameters).map_err(
                                    |error| {
                                        format!(
                                            "{} tool '{}': {error}",
                                            self.config.name, tool.name
                                        )
                                    },
                                )?,
                            },
                        })
                    })
                    .collect()
            })
            .transpose()
    }

    pub(super) fn build_request(
        &self,
        url: &str,
        api_key: Option<&str>,
    ) -> reqwest::RequestBuilder {
        let mut req = self.client.post(url);
        if let Some(key) = api_key {
            req = req.header(
                self.config.auth_header.as_str(),
                format!("{}{}", self.config.auth_prefix, key),
            );
        }
        req = req.header("Content-Type", "application/json");
        for (header, value) in &self.config.extra_headers {
            req = req.header(header.as_str(), value.as_str());
        }
        req
    }

    pub(super) fn retry_delay(
        attempt: u8,
        header_retry_after: Option<Duration>,
        body_retry_after: Option<Duration>,
    ) -> Result<Duration, Duration> {
        let exponential = Duration::from_millis(match attempt {
            0 => 1_000,
            1 => 3_000,
            2 => 7_000,
            _ => 15_000,
        });
        let delay = [Some(exponential), header_retry_after, body_retry_after]
            .into_iter()
            .flatten()
            .max()
            .unwrap_or(exponential);
        if delay > MAX_AUTOMATIC_RETRY_DELAY {
            Err(delay)
        } else {
            Ok(delay)
        }
    }

    pub(super) fn checked_retry_delay(
        &self,
        attempt: u8,
        header_retry_after: Option<Duration>,
        body_retry_after: Option<Duration>,
        detail: &str,
        api_key: Option<&str>,
    ) -> Result<Duration, ProviderRetryStopped> {
        Self::retry_delay(attempt, header_retry_after, body_retry_after).map_err(|required| {
            ProviderRetryStopped::new(
                &self.config.name,
                detail,
                &format!(
                    "The provider requires a wait of {:.3} seconds, above GlassWork's {} second automatic retry limit. No early retry was sent; wait at least that long before trying again.",
                    required.as_secs_f64(),
                    MAX_AUTOMATIC_RETRY_DELAY.as_secs(),
                ),
                api_key,
            )
        })
    }

    /// Only retry a rejected rate-limited request before any stream output.
    /// This replaces the host's plain fallback, within the existing attempt
    /// budget. Sleep remains inside the cancel-aware model future.
    pub(super) async fn wait_before_stream_retry(
        &self,
        attempt: &mut u8,
        detail: &str,
        header_retry_after: Option<Duration>,
        body_retry_after: Option<Duration>,
        api_key: Option<&str>,
        on_delta: &mut (dyn for<'a> FnMut(StreamDelta<'a>) + Send),
    ) -> Result<(), ProviderRetryStopped> {
        if *attempt + 1 >= MAX_CHAT_ATTEMPTS {
            return Err(ProviderRetryStopped::new(
                &self.config.name,
                detail,
                RequestSurface::Streamed.rate_limit_exhausted_reason(),
                api_key,
            ));
        }
        let delay = self.checked_retry_delay(
            *attempt,
            header_retry_after,
            body_retry_after,
            detail,
            api_key,
        )?;
        on_delta(StreamDelta::ProviderRetry(&format!(
            "{} rate limit — waiting {:.3} seconds before retry {}/{} on the same streaming request. Stop remains available.",
            self.config.name,
            delay.as_secs_f64(),
            *attempt + 2,
            MAX_CHAT_ATTEMPTS,
        )));
        sleep(delay).await;
        *attempt += 1;
        Ok(())
    }

    pub(super) fn should_retry_chat_failure(status: StatusCode, error_text: &str) -> bool {
        // Billing failures ride retryable statuses (OpenAI returns
        // `insufficient_quota` as HTTP 429), but no amount of retrying
        // funds an account — fail fast so the run can tell the user.
        if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)
            || super::is_permanent_billing_error(error_text)
        {
            return false;
        }
        // A request bigger than the per-minute token ceiling also rides
        // HTTP 429, but waiting cannot make a 500k-token payload fit a
        // 400k/min budget — fail fast so the loop layer shrinks the
        // history instead of resending it verbatim (the 2026-08-19 FEVR
        // run sent the identical oversized payload five times).
        if super::is_oversized_request_error(error_text) {
            return false;
        }
        status == StatusCode::TOO_MANY_REQUESTS
            || status == StatusCode::REQUEST_TIMEOUT
            || status == StatusCode::BAD_GATEWAY
            || status == StatusCode::SERVICE_UNAVAILABLE
            || status == StatusCode::GATEWAY_TIMEOUT
            || super::is_transient_provider_overload(error_text)
    }

    pub(super) fn retry_after_header(
        value: Option<&reqwest::header::HeaderValue>,
    ) -> Option<Duration> {
        Self::retry_after_header_at(value, chrono::Utc::now())
    }

    /// The error a rejected request returns once its retry policy is done
    /// ([`provider_http_error`]). Every retryable 429 is spent by the
    /// caller's own retry loop before it gets here.
    pub(super) fn http_error(
        &self,
        surface: RequestSurface,
        status: StatusCode,
        error_text: &str,
        api_key: Option<&str>,
    ) -> Box<dyn std::error::Error + Send + Sync> {
        provider_http_error(&self.config.name, surface, status, error_text, api_key)
    }

    fn retry_after_header_at(
        value: Option<&reqwest::header::HeaderValue>,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Option<Duration> {
        let value = value?.to_str().ok()?.trim();
        if let Ok(seconds) = value.parse::<u64>() {
            return Some(Duration::from_secs(seconds));
        }
        let date = chrono::DateTime::parse_from_rfc2822(value).ok()?;
        Some(
            (date.with_timezone(&chrono::Utc) - now)
                .to_std()
                .unwrap_or_default(),
        )
    }

    /// The provider's own wait from an error body: Google's structured
    /// `retryDelay`, else OpenAI's "try again in" message prose.
    pub(super) fn retry_after_from_error_body(raw: &str) -> Option<Duration> {
        let json = serde_json::from_str::<serde_json::Value>(raw).ok()?;
        find_retry_hint(&json, "retryDelay", parse_retry_delay)
            .or_else(|| find_retry_hint(&json, "message", parse_try_again_in))
    }

    fn chat_response_from_oai(
        provider_name: &str,
        provider_id: &str,
        request_model: &str,
        replay_reasoning: bool,
        oai_response: OaiResponse,
    ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
        let choice = oai_response
            .choices
            .first()
            .ok_or_else(|| format!("{provider_name} returned no response choices."))?;

        let content = choice
            .message
            .content
            .as_ref()
            .map(OaiMessageContent::to_text)
            .unwrap_or_default();

        if let Some(refusal) = choice.message.refusal.as_deref().filter(|s| !s.is_empty()) {
            return Err(super::IncompleteReply::new(
                provider_name,
                "provider refused the request",
                refusal.to_owned(),
            )
            .into());
        }
        let tool_calls = choice
            .message
            .tool_calls
            .as_ref()
            .map(|tcs| {
                tcs.iter()
                    .map(|tc| ToolCall {
                        id: tc.id.clone(),
                        function: ToolCallFunction {
                            name: tc.function.name.clone(),
                            arguments: tc.function.arguments.clone(),
                        },
                    })
                    .collect::<Vec<_>>()
            })
            .filter(|tcs| !tcs.is_empty());

        if content.trim().is_empty()
            && tool_calls.is_none()
            && !output_limit_reached(choice.finish_reason.as_deref())
            && !is_tool_finish(choice.finish_reason.as_deref())
        {
            return Err(Self::empty_assistant_text_error(
                provider_name,
                &oai_response.model,
                choice.finish_reason.as_deref(),
                choice.finish_message.as_deref(),
            )
            .into());
        }

        check_chat_finish(
            provider_name,
            choice.finish_reason.as_deref(),
            &content,
            choice.message.tool_calls.as_deref().unwrap_or_default(),
        )?;
        Ok(ChatResponse {
            output_limit_reached: output_limit_reached(choice.finish_reason.as_deref()),
            content,
            model: oai_response.model,
            usage: oai_response.usage.map(usage_from_oai),
            tool_calls,
            fallback: None,
            reasoning_details: response_details(
                provider_id,
                request_model,
                choice.message.tool_calls.as_deref().unwrap_or(&[]),
                choice
                    .message
                    .reasoning_content
                    .as_deref()
                    .filter(|_| replay_reasoning),
            ),
        })
    }

    pub(super) fn empty_assistant_text_error(
        provider_name: &str,
        model: &str,
        finish_reason: Option<&str>,
        finish_message: Option<&str>,
    ) -> String {
        let mut details = Vec::new();
        if let Some(reason) = finish_reason.and_then(non_empty_str) {
            details.push(format!("finish_reason={reason}"));
        }
        if let Some(message) = finish_message.and_then(non_empty_str) {
            details.push(format!("finish_message={message}"));
        }

        let detail_suffix = if details.is_empty() {
            String::new()
        } else {
            format!(" ({})", details.join(", "))
        };
        let model_suffix = non_empty_str(model)
            .map(|m| format!(" for {m}"))
            .unwrap_or_default();
        let action = match finish_reason
            .map(|reason| reason.to_ascii_lowercase())
            .as_deref()
        {
            Some("safety") | Some("content_filter") => {
                "The provider reported blocked generated content; revise the prompt or safety settings and try again."
            }
            Some("max_tokens") | Some("length") => {
                "The provider stopped at the token limit; raise the output limit or ask for a shorter answer."
            }
            Some("recitation") => {
                "The provider blocked the response for recitation; rephrase the request and try again."
            }
            Some("stop") => {
                "The provider marked the turn complete but sent no text; try again or choose another model."
            }
            _ => "Try again or choose another model.",
        };

        format!("{provider_name} returned no assistant text{model_suffix}{detail_suffix}. {action}")
    }

    fn streamed_request(
        &self,
        model: &str,
        messages: &[Message],
        tools: Option<&[ToolDefinition]>,
    ) -> Result<OaiRequest, String> {
        Ok(OaiRequest {
            model: model.to_string(),
            messages: self.checked_messages(model, messages)?,
            stream: true,
            // OpenAI proper and its well-known dialects only report usage
            // on streamed responses when asked; most gateways attach it to
            // the final chunk unprompted, and some strict providers reject
            // unknown fields — so the opt-in stays keyed to the dialects
            // known to want it.
            stream_options: if streamed_usage_requires_opt_in(&self.config.id) {
                Some(OaiStreamOptions {
                    include_usage: true,
                })
            } else {
                None
            },
            tools: self.convert_tools(model, tools)?,
            reasoning_effort: self.effort_for(model).map(ReasoningEffort::as_str),
        })
    }

    /// Serialize the body the streaming adapter passes to reqwest without
    /// making a request. Baseline tests record counts only, never this body.
    #[cfg(test)]
    pub(crate) fn serialize_streamed_request_for_measurement(
        &self,
        model: &str,
        messages: &[Message],
        tools: Option<&[ToolDefinition]>,
    ) -> Result<Vec<u8>, String> {
        let request = self.streamed_request(model, messages, tools)?;
        serde_json::to_vec(&request)
            .map_err(|error| format!("failed to serialize measurement request: {error}"))
    }

    pub async fn chat(
        &self,
        model: &str,
        api_key: Option<&str>,
        base_url: Option<&str>,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
    ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
        if self.config.requires_api_key && api_key.is_none() {
            return Err(missing_api_key_error(&self.config).into());
        }

        let base_url = base_url.unwrap_or(&self.config.default_base_url);
        let oai_messages = self.checked_messages(model, &messages)?;
        let oai_tools = self.convert_tools(model, tools)?;

        let request = OaiRequest {
            model: model.to_string(),
            messages: oai_messages,
            stream: false,
            stream_options: None,
            tools: oai_tools,
            reasoning_effort: self.effort_for(model).map(ReasoningEffort::as_str),
        };

        let url = format!("{}/chat/completions", base_url);
        let mut attempt = 0_u8;
        let response = loop {
            let response = match self
                .build_request(&url, api_key)
                .json(&request)
                .send()
                .await
            {
                Ok(response) => response,
                Err(error) => {
                    super::transport_error::wait_before_resend(
                        &self.config.name,
                        "chat request",
                        error,
                        &mut attempt,
                        api_key,
                        &mut |_| {},
                    )
                    .await?;
                    continue;
                }
            };

            if response.status().is_success() {
                break response;
            }

            let status = response.status();
            let header_retry_after = Self::retry_after_header(response.headers().get(RETRY_AFTER));
            let error_text = response.text().await?;
            let body_retry_after = Self::retry_after_from_error_body(&error_text);
            // Scrubbed like the error it returns: a provider may echo the
            // key, and this line reaches the log file reports quote.
            tracing::warn!(
                "{} API error (HTTP {}, attempt {}): {}",
                self.config.name,
                status,
                attempt + 1,
                super::redact::bounded(&error_text, api_key, MAX_ERROR_DETAIL_CHARS)
            );

            let retryable = Self::should_retry_chat_failure(status, &error_text);
            if attempt + 1 < MAX_CHAT_ATTEMPTS && retryable {
                sleep(self.checked_retry_delay(
                    attempt,
                    header_retry_after,
                    body_retry_after,
                    &super::extract_error_message(&error_text, api_key),
                    api_key,
                )?)
                .await;
                attempt += 1;
                continue;
            }

            if retryable && status == StatusCode::TOO_MANY_REQUESTS {
                // Every attempt in the budget met this rate limit. Untyped on
                // purpose: an exhausted rate limit is not a permanent stop, so
                // LlmManager may still try a transient fallback model.
                return Err(format!(
                    "{} API error: {}. {}",
                    self.config.name,
                    super::extract_error_message(&error_text, api_key)
                        .trim_end()
                        .trim_end_matches('.'),
                    RequestSurface::Plain.rate_limit_exhausted_reason(),
                )
                .into());
            }

            if status.as_u16() == 400 {
                // Log the request messages for debugging tool call format issues
                tracing::debug!(
                    "{} request had {} messages. Last 3:",
                    self.config.name,
                    request.messages.len()
                );
                for msg in request.messages.iter().rev().take(3).rev() {
                    tracing::debug!(
                        "  role={} content={:?} tool_call_id={:?} name={:?} has_tool_calls={}",
                        msg.role,
                        msg.content.as_ref().map(OaiRequestContent::preview),
                        msg.tool_call_id,
                        msg.name,
                        msg.tool_calls.is_some(),
                    );
                }
            }

            return Err(self.http_error(RequestSurface::Plain, status, &error_text, api_key));
        };

        let oai_response: OaiResponse = response.json().await.map_err(|error| {
            super::transport_error::describe(&self.config.name, "chat response", error, api_key)
        })?;
        Self::chat_response_from_oai(
            &self.config.name,
            &self.config.id,
            model,
            self.config.reasoning_replay != ReasoningReplay::None,
            oai_response,
        )
    }

    /// Streaming chat that keeps full tool-call support: kind-tagged deltas
    /// (answer, reasoning, pending tool-call names) are forwarded to
    /// `on_delta` as they arrive; tool-call fragments accumulate by index;
    /// the complete response is returned at the end exactly as
    /// [`Self::chat`] would have built it. Rate-limit rejections retry before
    /// stream output within the shared budget; other errors reach the caller.
    pub async fn chat_streamed(
        &self,
        model: &str,
        api_key: Option<&str>,
        base_url: Option<&str>,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
        on_delta: &mut (dyn for<'a> FnMut(StreamDelta<'a>) + Send),
    ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
        if self.config.requires_api_key && api_key.is_none() {
            return Err(missing_api_key_error(&self.config).into());
        }

        let base_url = base_url.unwrap_or(&self.config.default_base_url);
        let request = self.streamed_request(model, &messages, tools)?;

        let mut attempt = 0;
        let response = loop {
            let response = match self
                .build_request(&format!("{}/chat/completions", base_url), api_key)
                .json(&request)
                .send()
                .await
            {
                Ok(response) => response,
                Err(error) => {
                    super::transport_error::wait_before_resend(
                        &self.config.name,
                        "chat stream request",
                        error,
                        &mut attempt,
                        api_key,
                        on_delta,
                    )
                    .await?;
                    continue;
                }
            };
            if response.status().is_success() {
                break response;
            }
            let status = response.status();
            let header_retry_after = Self::retry_after_header(response.headers().get(RETRY_AFTER));
            let error_text = response.text().await?;
            if status == StatusCode::TOO_MANY_REQUESTS
                && Self::should_retry_chat_failure(status, &error_text)
            {
                self.wait_before_stream_retry(
                    &mut attempt,
                    &super::extract_error_message(&error_text, api_key),
                    header_retry_after,
                    Self::retry_after_from_error_body(&error_text),
                    api_key,
                    on_delta,
                )
                .await?;
                continue;
            }
            return Err(self.http_error(RequestSurface::Streamed, status, &error_text, api_key));
        };

        use futures::StreamExt;
        let mut byte_stream = response.bytes_stream();
        let mut lines = super::sse::SseLines::default();
        let mut content = String::new();
        let mut tool_calls: Vec<OaiToolCall> = Vec::new();
        let mut reasoning_content = None;
        let mut response_model = model.to_string();
        let mut usage: Option<Usage> = None;
        let mut done = false;
        let mut finish_reason: Option<String> = None;
        let mut refusal = String::new();

        while let Some(chunk_result) = byte_stream.next().await {
            let chunk = chunk_result.map_err(|error| {
                let detail = super::transport_error::describe(
                    &self.config.name,
                    "chat stream",
                    error,
                    api_key,
                );
                super::IncompleteReply::stream_read_error(&self.config.name, detail, &mut content)
            })?;
            lines.push(&chunk);
            while let Some(data) = lines.next_data(&self.config.name) {
                let data = data.map_err(|detail| {
                    super::IncompleteReply::stream_read_error(
                        &self.config.name,
                        detail,
                        &mut content,
                    )
                })?;
                if data.trim().is_empty() {
                    continue;
                }
                if data.trim() == "[DONE]" {
                    done = true;
                    break;
                }
                let parsed = serde_json::from_str::<OaiStreamChunk>(&data).map_err(|_| {
                    super::IncompleteReply::new(
                        &self.config.name,
                        "invalid chat stream event",
                        std::mem::take(&mut content),
                    )
                })?;
                if let Some(error) = parsed.error {
                    let detail = error
                        .get("message")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("provider stream error");
                    return Err(super::IncompleteReply::new(
                        &self.config.name,
                        &super::redact::bounded(detail, api_key, MAX_ERROR_DETAIL_CHARS),
                        content,
                    )
                    .into());
                }
                if let Some(streamed_model) = parsed.model.filter(|value| !value.is_empty()) {
                    response_model = streamed_model;
                }
                if let Some(streamed_usage) = parsed.usage {
                    usage = Some(usage_from_oai(streamed_usage));
                }
                let Some(choice) = parsed.choices.first() else {
                    continue;
                };
                if let Some(text) = &choice.delta.refusal {
                    refusal.push_str(text);
                }
                if choice.finish_reason.is_some() {
                    finish_reason.clone_from(&choice.finish_reason);
                }
                apply_stream_delta(
                    &choice.delta,
                    &mut content,
                    &mut tool_calls,
                    &mut reasoning_content,
                    on_delta,
                );
            }
            if done {
                break;
            }
        }

        if !refusal.is_empty() {
            return Err(super::IncompleteReply::new(
                &self.config.name,
                "provider refused the request",
                refusal,
            )
            .into());
        }
        if !done
            && finish_reason
                .as_deref()
                .is_none_or(|reason| reason.trim().is_empty())
        {
            return Err(super::IncompleteReply::new(
                &self.config.name,
                "stream ended before its finish signal",
                content,
            )
            .into());
        }
        check_chat_finish(
            &self.config.name,
            finish_reason.as_deref(),
            &content,
            &tool_calls,
        )?;
        let reasoning_details = response_details(
            &self.config.id,
            model,
            &tool_calls,
            reasoning_content
                .as_deref()
                .filter(|_| self.config.reasoning_replay != ReasoningReplay::None),
        );
        let tool_calls: Vec<ToolCall> = tool_calls
            .into_iter()
            .filter(|call| !call.function.name.is_empty())
            .map(|call| ToolCall {
                id: call.id,
                function: ToolCallFunction {
                    name: call.function.name,
                    arguments: call.function.arguments,
                },
            })
            .collect();

        if content.trim().is_empty()
            && tool_calls.is_empty()
            && !output_limit_reached(finish_reason.as_deref())
        {
            return Err(Self::empty_assistant_text_error(
                &self.config.name,
                &response_model,
                finish_reason.as_deref(),
                None,
            )
            .into());
        }

        Ok(ChatResponse {
            output_limit_reached: output_limit_reached(finish_reason.as_deref()),
            content,
            model: response_model,
            usage,
            tool_calls: if tool_calls.is_empty() {
                None
            } else {
                Some(tool_calls)
            },
            fallback: None,
            reasoning_details,
        })
    }

    pub fn has_default_models(&self) -> bool {
        !self.config.default_models.is_empty()
    }

    /// Live per-model vision capability from `GET /models`, keyed by model
    /// id. Unlike `list_models`, this always hits the endpoint — the static
    /// defaults don't cover off-catalog gateway models.
    pub async fn list_vision_support(
        &self,
        api_key: Option<&str>,
        base_url: Option<&str>,
    ) -> Result<HashMap<String, Option<bool>>, Box<dyn std::error::Error + Send + Sync>> {
        Ok(self
            .fetch_models(api_key, base_url)
            .await?
            .into_iter()
            .map(|m| {
                let supports_vision = vision_support_from_oai(&m);
                (m.id, supports_vision)
            })
            .collect())
    }

    async fn fetch_models(
        &self,
        api_key: Option<&str>,
        base_url: Option<&str>,
    ) -> Result<Vec<OaiModel>, Box<dyn std::error::Error + Send + Sync>> {
        let base_url = base_url.unwrap_or(&self.config.default_base_url);

        let mut req = self.client.get(format!("{}/models", base_url));
        if let Some(key) = api_key {
            req = req.header(
                self.config.auth_header.as_str(),
                format!("{}{}", self.config.auth_prefix, key),
            );
        }
        for (header, value) in &self.config.extra_headers {
            req = req.header(header.as_str(), value.as_str());
        }

        let response = req.send().await?;

        if !response.status().is_success() {
            let error_text = response.text().await?;
            return Err(format!(
                "{} models API error: {}",
                self.config.name,
                super::extract_error_message(&error_text, api_key)
            )
            .into());
        }

        let models_response: OaiModelsResponse = response.json().await?;
        Ok(models_response.data)
    }
}

impl Default for OpenAiCompatibleAdapter {
    fn default() -> Self {
        Self::new(super::providers::openai_config())
    }
}

fn is_tool_finish(reason: Option<&str>) -> bool {
    reason.is_some_and(|value| {
        value.eq_ignore_ascii_case("tool_calls") || value.eq_ignore_ascii_case("function_call")
    })
}

fn check_chat_finish(
    provider: &str,
    reason: Option<&str>,
    content: &str,
    calls: &[OaiToolCall],
) -> Result<(), super::IncompleteReply> {
    if let Some(reason) = reason {
        let normalized = reason.to_ascii_lowercase();
        if is_tool_finish(Some(reason))
            && (calls.is_empty()
                || calls
                    .iter()
                    .any(|call| call.id.trim().is_empty() || call.function.name.trim().is_empty()))
        {
            return Err(super::IncompleteReply::new(
                provider,
                "tool-call finish without a complete, identifiable call batch",
                content.to_owned(),
            ));
        }
        if !output_limit_reached(Some(reason))
            && !matches!(
                normalized.as_str(),
                "stop" | "end_turn" | "eos" | "tool_calls" | "function_call"
            )
        {
            let reason = super::redact::bounded(reason, None, 96);
            return Err(super::IncompleteReply::new(
                provider,
                &format!("finish_reason={reason}"),
                content.to_string(),
            ));
        }
    }
    Ok(())
}

/// Normalize the compatible providers' output-cap spellings at the adapter.
fn output_limit_reached(reason: Option<&str>) -> bool {
    reason.is_some_and(|reason| {
        matches!(
            reason.to_ascii_lowercase().as_str(),
            "length" | "max_tokens" | "max_output_tokens"
        )
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn html_provider_failures_keep_status_and_refusal_type_without_echoing_pages() {
        let page = "<!DOCTYPE html><html><body>private diagnostic body</body></html>";
        let error = super::provider_http_error(
            "Synthetic",
            super::RequestSurface::Plain,
            reqwest::StatusCode::INTERNAL_SERVER_ERROR,
            page,
            None,
        );
        assert!(error.to_string().contains("HTTP 500"));
        assert!(!error.to_string().contains("private diagnostic"));
        assert!(!error.to_string().contains("<html"));
        let refusal = super::provider_http_error(
            "Synthetic",
            super::RequestSurface::Plain,
            reqwest::StatusCode::FORBIDDEN,
            page,
            None,
        );
        assert!(refusal
            .downcast_ref::<super::ProviderRetryStopped>()
            .is_some());
        assert!(refusal.to_string().contains("HTTP 403"));
        let ordinary = super::provider_http_error(
            "Synthetic",
            super::RequestSurface::Plain,
            reqwest::StatusCode::BAD_REQUEST,
            r#"{"error":{"message":"precise synthetic reason"}}"#,
            None,
        );
        assert!(ordinary.to_string().contains("precise synthetic reason"));
    }

    use super::*;

    fn response_with_choice(choice: OaiChoice) -> OaiResponse {
        OaiResponse {
            choices: vec![choice],
            model: "gemini-2.5-flash".to_string(),
            usage: None,
        }
    }

    fn choice(content: Option<OaiMessageContent>) -> OaiChoice {
        OaiChoice {
            message: OaiResponseMessage {
                refusal: None,
                content,
                tool_calls: None,
                reasoning_content: None,
            },
            finish_reason: None,
            finish_message: None,
        }
    }

    #[test]
    fn billing_errors_never_retry_but_overloads_and_rate_limits_do() {
        // DeepSeek signals an unfunded account as HTTP 402; OpenAI as
        // HTTP 429 with insufficient_quota. Neither can be fixed by
        // retrying, so both must fail fast.
        assert!(!OpenAiCompatibleAdapter::should_retry_chat_failure(
            StatusCode::PAYMENT_REQUIRED,
            "Insufficient Balance",
        ));
        assert!(!OpenAiCompatibleAdapter::should_retry_chat_failure(
            StatusCode::TOO_MANY_REQUESTS,
            "insufficient_quota: You exceeded your current quota, please check your plan and billing details.",
        ));
        let adapter = OpenAiCompatibleAdapter::new(super::super::providers::openai_config());
        for code in [
            "insufficient_quota",
            "credit_balance_exhausted",
            "organization_spend_limit_exceeded",
            "project_spend_limit_exceeded",
            "organization_usage_limit_exceeded",
        ] {
            let body =
                serde_json::json!({"error":{"code":code,"message":"Account action required"}})
                    .to_string();
            for status in [
                StatusCode::PAYMENT_REQUIRED,
                StatusCode::UNAUTHORIZED,
                StatusCode::FORBIDDEN,
                StatusCode::TOO_MANY_REQUESTS,
                StatusCode::SERVICE_UNAVAILABLE,
            ] {
                assert!(!OpenAiCompatibleAdapter::should_retry_chat_failure(
                    status, &body
                ));
                for surface in [RequestSurface::Streamed, RequestSurface::Plain] {
                    let error = adapter.http_error(surface, status, &body, None);
                    assert!(error.is::<ProviderRetryStopped>());
                    // Account copy and the `code:` marker the host's text
                    // check reads, whatever the status says.
                    let text = error.to_string();
                    assert!(text.contains(&format!("{code}: ")), "{status}: {text}");
                    assert!(text.contains(BILLING_COPY), "{status}: {text}");
                    assert!(!text.contains(INVALID_KEY_COPY), "{status}: {text}");
                    assert!(!text.contains(PERMISSION_COPY), "{status}: {text}");
                }
            }
            for envelope in [
                serde_json::json!({"code":code}),
                serde_json::json!({"error":{"code":code}}),
                serde_json::json!({"error":{"type":code}}),
                serde_json::json!({"error":{"code":null,"type":code}}),
                serde_json::json!({"error":{"code":" ","type":code}}),
            ] {
                assert!(super::super::requires_account_action(&envelope));
                let text = adapter
                    .http_error(
                        RequestSurface::Streamed,
                        StatusCode::FORBIDDEN,
                        &envelope.to_string(),
                        None,
                    )
                    .to_string();
                assert!(text.contains(BILLING_COPY), "{text}");
            }
        }
        assert!(!super::super::requires_account_action(&serde_json::json!({
            "error":{"code":"server_error","message":"organization_usage_limit_exceeded"}
        })));
        assert!(
            !super::super::requires_account_action(&serde_json::json!({
                "error":{"code":"server_error","type":"insufficient_quota"}
            })),
            "a real code retains precedence over type"
        );
        // Genuine overloads and plain rate limits keep retry-then-fail.
        assert!(OpenAiCompatibleAdapter::should_retry_chat_failure(
            StatusCode::TOO_MANY_REQUESTS,
            "Rate limit reached for requests",
        ));
        assert!(OpenAiCompatibleAdapter::should_retry_chat_failure(
            StatusCode::SERVICE_UNAVAILABLE,
            "The model is overloaded. Please try again later.",
        ));
    }

    #[test]
    fn access_denials_never_retry_even_when_the_body_says_unavailable() {
        let adapter = OpenAiCompatibleAdapter::new(super::super::providers::openai_config());
        for status in [StatusCode::UNAUTHORIZED, StatusCode::FORBIDDEN] {
            let key = "SYNTHETIC_ACTIVE_KEY";
            let body = format!(r#"{{"error":{{"message":"Model unavailable for key {key}"}}}}"#);
            assert!(!OpenAiCompatibleAdapter::should_retry_chat_failure(
                status, &body
            ));
            for surface in [RequestSurface::Streamed, RequestSurface::Plain] {
                let error = adapter.http_error(surface, status, &body, Some(key));
                assert!(error.is::<ProviderRetryStopped>());
                let text = error.to_string();
                assert!(!text.contains(key));
                assert!(!text.contains("GlassWork retried"));
                // A 401 names the key; a 403 names the key's access.
                let (named, other) = if status == StatusCode::UNAUTHORIZED {
                    (INVALID_KEY_COPY, PERMISSION_COPY)
                } else {
                    (PERMISSION_COPY, INVALID_KEY_COPY)
                };
                assert!(text.contains(named), "{status}: {text}");
                assert!(!text.contains(other), "{status}: {text}");
                assert!(!text.contains(BILLING_COPY), "{status}: {text}");
                // friendlyRunError keeps copy carrying this phrase verbatim
                // instead of rewriting "unavailable" into an overload retry.
                assert!(text.contains("GlassWork did not retry"), "{text}");
                // Only a streamed request has a plain fallback to withhold.
                assert_eq!(
                    text.contains("plain-request fallback"),
                    surface == RequestSurface::Streamed,
                    "{surface:?}: {text}"
                );
            }
        }
        assert!(OpenAiCompatibleAdapter::should_retry_chat_failure(
            StatusCode::SERVICE_UNAVAILABLE,
            "Model unavailable",
        ));
    }

    /// 3D-4: a provider that rejects a run on its first turn (bad key, no
    /// credit) names the cause in its own words and points at the setting
    /// that fixes it. Mistral sends `detail`, not `message`, so its reason
    /// reached the user as raw JSON.
    #[test]
    fn dead_on_arrival_errors_read_detail_and_point_at_settings() {
        let detail = r#"{"detail":"Invalid API Key"}"#;
        assert_eq!(
            super::super::extract_error_message(detail, None),
            "Invalid API Key"
        );
        assert_eq!(
            super::super::extract_error_message(r#"{"message":"m","detail":"d"}"#, None),
            "m",
            "message outranks detail"
        );
        let adapter = OpenAiCompatibleAdapter::new(super::super::providers::mistral_config());
        for surface in [RequestSurface::Streamed, RequestSurface::Plain] {
            let text = adapter
                .http_error(surface, StatusCode::UNAUTHORIZED, detail, None)
                .to_string();
            assert!(
                text.starts_with(
                    "Mistral AI API error: Invalid API Key. The provider did not accept the API key."
                ),
                "{text}"
            );
            assert!(!text.contains("{"), "{text}");
        }
        let billing = r#"{"error":{"code":"insufficient_quota","message":"No credit."}}"#;
        let text = adapter
            .http_error(
                RequestSurface::Streamed,
                StatusCode::TOO_MANY_REQUESTS,
                billing,
                None,
            )
            .to_string();
        assert!(
            text.contains(
                "Add credit, raise the spend limit or check billing at the provider, or choose another model"
            ),
            "{text}"
        );
    }

    /// A single request over the per-minute token ceiling rides HTTP 429
    /// but can never succeed by waiting — it must fail fast so the loop
    /// layer shrinks the payload instead of resending it verbatim (the
    /// 2026-08-19 FEVR run sent the identical ~500k-token payload five
    /// times). Rolling-window exhaustion keeps the backoff retry.
    #[test]
    fn oversized_requests_fail_fast_instead_of_retrying_verbatim() {
        assert!(!OpenAiCompatibleAdapter::should_retry_chat_failure(
            StatusCode::TOO_MANY_REQUESTS,
            "Request too large for gpt-5.5 (for limit gpt-5.5-long-context) in \
             organization org-x on tokens per min (TPM): Limit 400000, Requested 500713.",
        ));
        assert!(OpenAiCompatibleAdapter::should_retry_chat_failure(
            StatusCode::TOO_MANY_REQUESTS,
            "Rate limit reached for gpt-4o in organization org-x on tokens per min \
             (TPM): Limit 30000, Used 29500, Requested 800.",
        ));
        let adapter = OpenAiCompatibleAdapter::new(super::super::providers::openai_config());
        let oversized = serde_json::json!({"error":{
            "code":"rate_limit_exceeded",
            "message":"Request too large: tokens per min: Limit 400000, Requested 500713."
        }})
        .to_string();
        for surface in [RequestSurface::Streamed, RequestSurface::Plain] {
            assert!(
                !adapter
                    .http_error(surface, StatusCode::TOO_MANY_REQUESTS, &oversized, None)
                    .is::<ProviderRetryStopped>(),
                "oversized requests retain host history repair"
            );
        }
    }

    #[test]
    fn rejects_blank_assistant_text_with_finish_metadata() {
        let mut choice = choice(Some(OaiMessageContent::Text("  ".to_string())));
        choice.finish_reason = Some("SAFETY".to_string());
        choice.finish_message = Some("blocked by safety filter".to_string());

        let error = OpenAiCompatibleAdapter::chat_response_from_oai(
            "Google AI",
            "google",
            "gemini-2.5-flash",
            false,
            response_with_choice(choice),
        )
        .expect_err("blank assistant text should fail")
        .to_string();

        assert!(error.contains("Google AI returned no assistant text"));
        assert!(error.contains("for gemini-2.5-flash"));
        assert!(error.contains("finish_reason=SAFETY"));
        assert!(error.contains("finish_message=blocked by safety filter"));
        assert!(error.contains("blocked generated content"));
    }

    #[test]
    fn extracts_text_from_content_parts() {
        let response = OpenAiCompatibleAdapter::chat_response_from_oai(
            "Google AI",
            "google",
            "gemini-2.5-flash",
            false,
            response_with_choice(choice(Some(OaiMessageContent::Parts(vec![
                OaiContentPart {
                    text: Some("Hello ".to_string()),
                },
                OaiContentPart {
                    text: Some("world".to_string()),
                },
            ])))),
        )
        .expect("content parts should parse");

        assert_eq!(response.content, "Hello world");
    }

    #[test]
    fn permits_tool_call_response_without_text() {
        let mut choice = choice(None);
        choice.message.tool_calls = Some(vec![OaiToolCall {
            id: "call-1".to_string(),
            call_type: "function".to_string(),
            extra_content: None,
            function: OaiToolCallFunction {
                name: "lookup".to_string(),
                arguments: "{}".to_string(),
            },
        }]);

        let response = OpenAiCompatibleAdapter::chat_response_from_oai(
            "Google AI",
            "google",
            "gemini-2.5-flash",
            false,
            response_with_choice(choice),
        )
        .expect("tool-only response should parse");

        assert_eq!(response.content, "");
        assert_eq!(response.tool_calls.expect("tool call").len(), 1);
    }

    #[test]
    fn rejects_responses_without_choices() {
        let error = OpenAiCompatibleAdapter::chat_response_from_oai(
            "Google AI",
            "google",
            "gemini-2.5-flash",
            false,
            OaiResponse {
                choices: Vec::new(),
                model: "gemini-2.5-flash".to_string(),
                usage: None,
            },
        )
        .expect_err("missing choices should fail");

        assert_eq!(error.to_string(), "Google AI returned no response choices.");
    }

    #[test]
    fn retry_delay_honors_provider_minimum_and_defers_excessive_waits() {
        assert_eq!(
            OpenAiCompatibleAdapter::retry_delay(0, Some(Duration::from_secs(4)), None),
            Ok(Duration::from_secs(4))
        );
        assert_eq!(
            OpenAiCompatibleAdapter::retry_delay(2, None, Some(Duration::from_secs(90))),
            Ok(Duration::from_secs(90))
        );
        assert_eq!(
            OpenAiCompatibleAdapter::retry_delay(0, Some(Duration::from_secs(600)), None),
            Err(Duration::from_secs(600))
        );
        assert_eq!(
            OpenAiCompatibleAdapter::retry_delay(1, Some(Duration::from_secs(1)), None),
            Ok(Duration::from_secs(3))
        );
    }

    #[test]
    fn retry_after_preserves_numeric_and_http_date_hints() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-09-22T03:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        for (value, expected) in [
            ("90", Some(Duration::from_secs(90))),
            (
                "Tue, 22 Sep 2026 03:01:30 GMT",
                Some(Duration::from_secs(90)),
            ),
            ("Tue, 22 Sep 2026 02:59:00 GMT", Some(Duration::ZERO)),
            ("not a date", None),
            ("-3", None),
        ] {
            let header = reqwest::header::HeaderValue::from_str(value).unwrap();
            assert_eq!(
                OpenAiCompatibleAdapter::retry_after_header_at(Some(&header), now),
                expected,
                "{value}",
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn stream_retry_wait_is_visible_honors_ninety_seconds_and_stays_bounded() {
        let adapter = OpenAiCompatibleAdapter::new(super::super::providers::openai_config());
        let mut attempt = 0;
        let mut notices = Vec::new();
        let start = tokio::time::Instant::now();
        adapter
            .wait_before_stream_retry(
                &mut attempt,
                "rate_limit_exceeded",
                Some(Duration::from_secs(90)),
                None,
                None,
                &mut |delta| {
                    if let StreamDelta::ProviderRetry(text) = delta {
                        notices.push(text.to_string());
                    }
                },
            )
            .await
            .unwrap();
        assert_eq!(start.elapsed(), Duration::from_secs(90));
        assert_eq!(attempt, 1);
        assert_eq!(notices.len(), 1);
        assert!(notices[0].contains("90.000 seconds"));
        assert!(notices[0].contains("retry 2/4"));

        let start = tokio::time::Instant::now();
        let error = adapter
            .wait_before_stream_retry(
                &mut attempt,
                "rate_limit_exceeded: ACTIVE_SECRET",
                Some(Duration::from_secs(600)),
                None,
                Some("ACTIVE_SECRET"),
                &mut |_| panic!("a deferred request must not announce a retry"),
            )
            .await
            .unwrap_err();
        assert_eq!(start.elapsed(), Duration::ZERO);
        assert_eq!(attempt, 1, "no extra request authorized");
        assert!(error.to_string().contains("No early retry was sent"));
        assert!(!error.to_string().contains("ACTIVE_SECRET"));

        attempt = MAX_CHAT_ATTEMPTS - 1;
        let error = adapter
            .wait_before_stream_retry(
                &mut attempt,
                "rate_limit_exceeded",
                None,
                None,
                None,
                &mut |_| panic!("exhausted retries must not announce another request"),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("retry budget is exhausted"));
        assert_eq!(attempt, MAX_CHAT_ATTEMPTS - 1);
    }

    #[tokio::test(start_paused = true)]
    async fn cancelling_stream_retry_wait_sends_no_followup_request() {
        let adapter = OpenAiCompatibleAdapter::new(super::super::providers::openai_config());
        let mut attempt = 0;
        let mut notices = Vec::new();
        let mut next_requests = 0;
        let start = tokio::time::Instant::now();
        {
            let next_request = async {
                adapter
                    .wait_before_stream_retry(
                        &mut attempt,
                        "rate_limit_exceeded",
                        Some(Duration::from_secs(90)),
                        None,
                        None,
                        &mut |delta| {
                            if let StreamDelta::ProviderRetry(text) = delta {
                                notices.push(text.to_string());
                            }
                        },
                    )
                    .await
                    .unwrap();
                next_requests += 1;
            };
            tokio::select! {
                _ = next_request => panic!("retry dispatched before the provider wait"),
                _ = sleep(Duration::from_millis(250)) => {},
            }
        }
        assert_eq!(start.elapsed(), Duration::from_millis(250));
        assert_eq!(next_requests, 0);
        assert_eq!(attempt, 0);
        assert_eq!(notices.len(), 1);
    }

    fn png_image() -> crate::llm::ImageContent {
        crate::llm::ImageContent {
            media_type: "image/png".to_string(),
            data: "aGVsbG8=".to_string(),
        }
    }

    fn request_json(messages: Vec<Message>) -> serde_json::Value {
        let request = OaiRequest {
            model: "gpt-5.4".to_string(),
            messages: OpenAiCompatibleAdapter::convert_messages(&messages, "test", "test"),
            stream: false,
            stream_options: None,
            tools: None,
            reasoning_effort: None,
        };
        serde_json::to_value(&request).expect("request should serialize")
    }

    #[test]
    fn user_message_with_image_serializes_text_and_image_url_parts() {
        let message = Message::user("What is in this image?").with_images(vec![png_image()]);
        let json = request_json(vec![message]);

        let parts = json["messages"][0]["content"]
            .as_array()
            .expect("user content should be parts");
        assert_eq!(parts[0]["type"], "text");
        assert_eq!(parts[0]["text"], "What is in this image?");
        assert_eq!(parts[1]["type"], "image_url");
        let url = parts[1]["image_url"]["url"].as_str().expect("url");
        assert!(url.starts_with("data:image/png;base64,"), "got {url}");
    }

    #[test]
    fn tool_message_with_image_appends_synthetic_user_message() {
        let message =
            Message::tool_result("call-9", "chart rendered").with_images(vec![png_image()]);
        let json = request_json(vec![message]);

        let messages = json["messages"].as_array().expect("messages");
        assert_eq!(messages.len(), 2);

        // Tool message stays text-only, exactly as without images.
        assert_eq!(messages[0]["role"], "tool");
        assert_eq!(messages[0]["content"], "chart rendered");
        assert_eq!(messages[0]["tool_call_id"], "call-9");

        // Followed immediately by a user message carrying the images.
        assert_eq!(messages[1]["role"], "user");
        let parts = messages[1]["content"].as_array().expect("parts");
        assert_eq!(parts[0]["type"], "text");
        assert_eq!(
            parts[0]["text"],
            "Rendered image output from tool call call-9:"
        );
        assert_eq!(parts[1]["type"], "image_url");
    }

    fn tool_call(id: &str) -> crate::llm::ToolCall {
        crate::llm::ToolCall {
            id: id.to_string(),
            function: crate::llm::ToolCallFunction {
                name: "inspect".to_string(),
                arguments: "{}".to_string(),
            },
        }
    }

    /// Regression: two renders in ONE assistant turn. The images may not
    /// split the tool replies — Moonshot rejected the whole request for the
    /// second id when they did, after both tools had already run.
    #[test]
    fn parallel_image_tool_results_keep_their_tool_replies_adjacent() {
        let messages = vec![
            Message::assistant_with_tool_calls(
                String::new(),
                vec![tool_call("inspect:35"), tool_call("inspect:36")],
            ),
            Message::tool_result("inspect:35", "sensitivity rendered")
                .with_images(vec![png_image()]),
            Message::tool_result("inspect:36", "cash flow rendered").with_images(vec![png_image()]),
        ];
        let converted = OpenAiCompatibleAdapter::default()
            .checked_messages("test", &messages)
            .expect("a parallel image batch must satisfy the wire contract");

        let roles: Vec<&str> = converted.iter().map(|m| m.role.as_str()).collect();
        assert_eq!(roles, vec!["assistant", "tool", "tool", "user", "user"]);
        assert_eq!(converted[1].tool_call_id.as_deref(), Some("inspect:35"));
        assert_eq!(converted[2].tool_call_id.as_deref(), Some("inspect:36"));
    }

    #[test]
    fn adjacency_check_flags_an_interrupted_tool_run() {
        let messages = vec![
            OaiMessage {
                role: "assistant".to_string(),
                content: Some(OaiRequestContent::Text(String::new())),
                tool_calls: Some(vec![OaiToolCall {
                    id: "inspect:35".to_string(),
                    call_type: "function".to_string(),
                    extra_content: None,
                    function: OaiToolCallFunction {
                        name: "inspect".to_string(),
                        arguments: "{}".to_string(),
                    },
                }]),
                tool_call_id: None,
                name: None,
                reasoning_content: None,
            },
            OaiMessage {
                role: "user".to_string(),
                content: Some(OaiRequestContent::Text("images".to_string())),
                tool_calls: None,
                tool_call_id: None,
                name: None,
                reasoning_content: None,
            },
        ];

        let error = validate_tool_call_adjacency(&messages)
            .expect_err("an unanswered tool call must not reach the provider");
        assert!(error.contains("inspect:35"), "got {error}");
        assert!(error.contains("user"), "got {error}");
    }

    #[test]
    fn adjacency_check_accepts_a_normal_tool_turn() {
        let messages = vec![
            Message::assistant_with_tool_calls(String::new(), vec![tool_call("call-1")]),
            Message::tool_result("call-1", "rows: 12"),
            Message::user("thanks"),
        ];
        OpenAiCompatibleAdapter::default()
            .checked_messages("test", &messages)
            .expect("valid history");
    }

    #[test]
    fn assistant_with_tool_calls_keeps_empty_string_content_for_gemini() {
        let message = Message::assistant_with_tool_calls(
            "",
            vec![ToolCall {
                id: "call-1".to_string(),
                function: ToolCallFunction {
                    name: "lookup".to_string(),
                    arguments: "{}".to_string(),
                },
            }],
        );
        let json = request_json(vec![message, Message::user("")]);

        // Assistant with tool calls sends empty string, not null.
        assert_eq!(json["messages"][0]["content"], "");
        // Empty user content also serializes as an empty string.
        assert_eq!(json["messages"][1]["content"], "");
    }

    #[test]
    fn empty_tool_result_serializes_content_field() {
        let request = OaiRequest {
            model: "nvidia/nemotron-3-nano-30b-a3b".to_string(),
            messages: OpenAiCompatibleAdapter::convert_messages(
                &[Message::tool_result("call-1", "")],
                "test",
                "test",
            ),
            stream: false,
            stream_options: None,
            tools: None,
            reasoning_effort: None,
        };
        let serialized = serde_json::to_string(&request).expect("request should serialize");

        // Strict providers reject messages that omit content entirely.
        assert!(serialized.contains(r#""content":"""#), "got {serialized}");
    }

    #[test]
    fn stream_options_serialize_only_when_opted_in() {
        // Strict providers reject unknown fields, so the opt-in must be
        // omitted entirely when unset.
        let opted_in = OaiRequest {
            model: "gpt-5.4".to_string(),
            messages: Vec::new(),
            stream: true,
            stream_options: Some(OaiStreamOptions {
                include_usage: true,
            }),
            tools: None,
            reasoning_effort: None,
        };
        let value = serde_json::to_value(&opted_in).expect("request should serialize");
        assert_eq!(value["stream_options"]["include_usage"], true);

        let unset = OaiRequest {
            model: "z-ai/glm-5.2".to_string(),
            messages: Vec::new(),
            stream: true,
            stream_options: None,
            tools: None,
            reasoning_effort: None,
        };
        let value = serde_json::to_value(&unset).expect("request should serialize");
        assert!(value.get("stream_options").is_none());
    }

    #[test]
    fn streamed_usage_opt_in_covers_known_openai_dialects() {
        for id in [
            "openai",
            "groq",
            "deepseek",
            "mistral",
            "openrouter",
            "glasswork_pro",
            "glasswork_cloud",
        ] {
            assert!(
                streamed_usage_requires_opt_in(id),
                "expected streamed-usage opt-in for {id}"
            );
        }
        // Unknown or strict dialects keep the field omitted entirely.
        assert!(!streamed_usage_requires_opt_in("zai"));
        assert!(!streamed_usage_requires_opt_in("some-custom-gateway"));
    }

    /// Chat Completions reports cache hits under prompt_tokens_details; a
    /// provider that omits it reports None, never a fabricated zero.
    #[test]
    fn compat_usage_reads_prompt_tokens_details_cached_tokens() {
        let usage = |raw: &str| usage_from_oai(serde_json::from_str(raw).expect("usage"));
        let cached = usage(
            r#"{"prompt_tokens":100,"completion_tokens":5,"total_tokens":105,
                "prompt_tokens_details":{"cached_tokens":64}}"#,
        );
        assert_eq!(cached.prompt_tokens, 100);
        assert_eq!(cached.cached_prompt_tokens, Some(64));
        let plain = usage(r#"{"prompt_tokens":100,"completion_tokens":5,"total_tokens":105}"#);
        assert_eq!(plain.cached_prompt_tokens, None);
        // An unexpected details shape must not fail the usage parse.
        let odd = usage(
            r#"{"prompt_tokens":100,"completion_tokens":5,"total_tokens":105,
                "prompt_tokens_details":{"cached_tokens":"64"}}"#,
        );
        assert_eq!(odd.prompt_tokens, 100);
        assert_eq!(odd.cached_prompt_tokens, None);
    }

    #[test]
    fn parses_openrouter_model_metadata() {
        let json = r#"{"data":[
            {"id":"qwen/qwen3-vl","context_length":131072,
             "architecture":{"input_modalities":["text","image"],"output_modalities":["text"]}},
            {"id":"z-ai/glm-5.2","context_length":204800,
             "architecture":{"input_modalities":["text"]}},
            {"id":"gpt-4o"}
        ]}"#;
        let response: OaiModelsResponse = serde_json::from_str(json).expect("should parse");

        // The unused context_length keys prove unknown metadata stays ignored.
        let vision: Vec<Option<bool>> = response.data.iter().map(vision_support_from_oai).collect();
        assert_eq!(vision, vec![Some(true), Some(false), None]);
    }

    #[test]
    fn provider_configuration_adapts_kimi_docx_schemas_without_changing_other_wires() {
        let catalog = glassdocx_agent::tool_catalog();
        let schemas: Vec<_> = catalog
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| ToolDefinition {
                name: tool["name"].as_str().unwrap().to_owned(),
                description: tool["description"].as_str().unwrap().to_owned(),
                parameters: tool["inputSchema"].clone(),
            })
            .collect();
        let kimi = OpenAiCompatibleAdapter::new(super::super::providers::kimi_config());
        let prepared = kimi
            .convert_tools("kimi-k3", Some(&schemas))
            .unwrap()
            .unwrap();
        assert_eq!(prepared.len(), 5);
        assert!(!serde_json::to_string(&prepared)
            .unwrap()
            .contains("\"oneOf\""));
        let unchanged = OpenAiCompatibleAdapter::default()
            .convert_tools("gpt-5.4", Some(&schemas))
            .unwrap()
            .unwrap();
        assert_eq!(unchanged[0].function.parameters, schemas[0].parameters);
    }

    /// Moonshot rejects raw `oneOf` whichever route reaches it: a Kimi model
    /// through OpenRouter or GlassRouter must be sent the lowered schema.
    #[tokio::test]
    async fn kimi_models_through_gateways_are_sent_the_moonshot_schema() {
        let catalog = glassdocx_agent::tool_catalog();
        let schemas: Vec<_> = catalog
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| ToolDefinition {
                name: tool["name"].as_str().unwrap().to_owned(),
                description: tool["description"].as_str().unwrap().to_owned(),
                parameters: tool["inputSchema"].clone(),
            })
            .collect();
        let completion = super::super::test_http::response(
            "200 OK",
            &[("Content-Type", "application/json")],
            br#"{"model":"kimi","choices":[{"message":{"content":"ok"}}]}"#,
        );
        for (config, model, lowered) in [
            (
                super::super::providers::openrouter_config(),
                "moonshotai/kimi-k3",
                true,
            ),
            (
                super::super::providers::glasswork_pro_config(),
                "kimi-k3",
                true,
            ),
            (
                super::super::providers::glasswork_pro_config(),
                "kimi-k2.7-code",
                true,
            ),
            (
                super::super::providers::openrouter_config(),
                "z-ai/glm-5.2",
                false,
            ),
        ] {
            let (address, requests) = super::super::test_http::serve(vec![completion.clone()]);
            OpenAiCompatibleAdapter::new(config)
                .chat(
                    model,
                    Some("test-key"),
                    Some(&format!("http://{address}/v1")),
                    vec![Message::user("draft")],
                    Some(&schemas),
                )
                .await
                .unwrap();
            let request = requests.recv().unwrap();
            assert_eq!(!request.contains("\"oneOf\""), lowered, "{model}");
        }
    }

    /// A managed-route call without its account credential refuses before
    /// any request, on every entry point, with copy that sends the user to
    /// their own keys or a local model. A BYOK provider still names itself.
    #[tokio::test]
    async fn a_missing_managed_key_points_to_settings_without_naming_the_route() {
        let unreachable = format!("http://{}/v1", super::super::test_http::refused_address());
        let base_url = Some(unreachable.as_str());
        for config in [
            super::super::providers::glasswork_pro_config(),
            super::super::providers::glasswork_cloud_config(),
        ] {
            let adapter = OpenAiCompatibleAdapter::new(config);
            let errors = [
                adapter
                    .chat(
                        "glassrouter/auto",
                        None,
                        base_url,
                        vec![Message::user("hi")],
                        None,
                    )
                    .await,
                adapter
                    .chat_streamed(
                        "glassrouter/auto",
                        None,
                        base_url,
                        vec![Message::user("hi")],
                        None,
                        &mut |_| {},
                    )
                    .await,
                adapter
                    .chat_responses(
                        "glassrouter/auto",
                        None,
                        base_url,
                        vec![Message::user("hi")],
                        None,
                    )
                    .await,
                adapter
                    .chat_streamed_responses(
                        "glassrouter/auto",
                        None,
                        base_url,
                        vec![Message::user("hi")],
                        None,
                        &mut |_| {},
                    )
                    .await,
            ];
            for error in errors {
                let error = error.unwrap_err().to_string();
                assert_eq!(
                    error,
                    "No model provider is connected. Connect your ChatGPT plan or add a provider API key in Settings > Models, or choose a local model."
                );
                assert!(!error.contains("GlassRouter"), "{error}");
            }
        }
        let byok = OpenAiCompatibleAdapter::default()
            .chat("gpt-5.5", None, base_url, vec![Message::user("hi")], None)
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(byok, "API key required for OpenAI");
    }

    /// A stream byte that is not UTF-8 fails the turn loudly and names the
    /// provider, instead of a bare decoder error or a silently altered line.
    #[tokio::test]
    async fn invalid_utf8_mid_stream_fails_naming_the_provider() {
        let mut body = b"data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n".to_vec();
        body.extend_from_slice(b"data: {\"choices\":[{\"delta\":{\"content\":\"\xff\xfe\"}}]}\n\n");
        body.extend_from_slice(b"data: [DONE]\n\n");
        let (address, _) = super::super::test_http::serve(vec![super::super::test_http::response(
            "200 OK",
            &[("Content-Type", "text/event-stream")],
            &body,
        )]);
        let error = OpenAiCompatibleAdapter::default()
            .chat_streamed(
                "gpt-5.4",
                Some("test-key"),
                Some(&format!("http://{address}/v1")),
                vec![Message::user("hi")],
                None,
                &mut |_| {},
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("OpenAI"), "{error}");
        assert!(error.contains("UTF-8"), "{error}");
    }

    /// 3D-1: a connect the OS refused never reached the provider, so the
    /// adapter resends it inside its own attempt budget after the shared
    /// backoff, and says so. The port comes up only once the first failure
    /// was announced, so the resend is what succeeds.
    #[tokio::test]
    async fn a_refused_connect_is_announced_and_resent_after_the_backoff() {
        let address = super::super::test_http::refused_address();
        let completion = super::super::test_http::response(
            "200 OK",
            &[("Content-Type", "text/event-stream")],
            b"data: {\"choices\":[{\"delta\":{\"content\":\"Recovered.\"}}]}\n\ndata: [DONE]\n\n",
        );
        let mut notices = Vec::new();
        let mut served = None;
        let started = std::time::Instant::now();
        let response = OpenAiCompatibleAdapter::default()
            .chat_streamed(
                "gpt-5.4",
                Some("test-key"),
                Some(&format!("http://{address}/v1")),
                vec![Message::user("hi")],
                None,
                &mut |delta| {
                    if let StreamDelta::ProviderRetry(text) = delta {
                        notices.push(text.to_string());
                        let listener = std::net::TcpListener::bind(address)
                            .expect("the refused port can be bound now");
                        served = Some(super::super::test_http::serve_on(
                            listener,
                            vec![completion.clone()],
                        ));
                    }
                },
            )
            .await
            .expect("the resend reaches the provider");
        assert_eq!(response.content, "Recovered.");
        assert_eq!(
            notices,
            vec!["OpenAI could not be reached — waiting 1.000 seconds before retry 2/4. Stop remains available."]
        );
        assert!(started.elapsed() >= Duration::from_secs(1));
        served
            .expect("the port came up")
            .recv()
            .expect("the resent request arrived");
    }

    /// A stream that breaks after the provider answered is not resent by
    /// the adapter: the provider may already have billed that output.
    #[tokio::test]
    async fn a_stream_cut_mid_body_is_not_resent_by_the_adapter() {
        let body = b"data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n";
        let mut truncated = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len() + 100
        )
        .into_bytes();
        truncated.extend_from_slice(body);
        let (address, requests) = super::super::test_http::serve(vec![truncated]);
        let mut retries = 0;
        let error = OpenAiCompatibleAdapter::default()
            .chat_streamed(
                "gpt-5.4",
                Some("test-key"),
                Some(&format!("http://{address}/v1")),
                vec![Message::user("hi")],
                None,
                &mut |delta| {
                    if matches!(delta, StreamDelta::ProviderRetry(_)) {
                        retries += 1;
                    }
                },
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("OpenAI chat stream failed"), "{error}");
        assert_eq!(retries, 0);
        requests.recv().expect("the one request");
        assert!(requests.try_recv().is_err(), "no second request");
    }

    /// The plain request IS the fallback, and an ordinary rate limit is not
    /// an account problem: a spent 429 budget says so, and stays untyped so
    /// LlmManager may still try a transient fallback model.
    #[tokio::test(start_paused = true)]
    async fn plain_request_names_a_spent_rate_limit_budget() {
        let rate_limited = super::super::test_http::response(
            "429 Too Many Requests",
            &[("Content-Type", "application/json")],
            br#"{"error":{"code":"rate_limit_exceeded","message":"Rate limit reached for requests."}}"#,
        );
        let (address, requests) =
            super::super::test_http::serve(vec![rate_limited; usize::from(MAX_CHAT_ATTEMPTS)]);
        // Paused time auto-advances into any armed timer while a real
        // loopback connect is pending, so the chat client's connect timeout
        // would fire spuriously here. This test is about the 429 budget.
        let adapter = OpenAiCompatibleAdapter {
            client: Client::new(),
            effort: None,
            config: super::super::providers::openai_config(),
        };
        let error = adapter
            .chat(
                "gpt-5.4",
                Some("test-key"),
                Some(&format!("http://{address}/v1")),
                vec![Message::user("hi")],
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(requests.try_iter().count(), usize::from(MAX_CHAT_ATTEMPTS));
        assert!(!error.is::<ProviderRetryStopped>());
        let text = error.to_string();
        assert_eq!(
            text,
            format!(
                "OpenAI API error: Rate limit reached for requests. {}",
                RequestSurface::Plain.rate_limit_exhausted_reason()
            )
        );
        assert!(text.contains("retry budget is exhausted"), "{text}");
        assert!(!text.contains("account or quota"), "{text}");
        assert!(!text.contains("plain-request fallback"), "{text}");
    }

    fn metadata_history(response: ChatResponse) -> Vec<Message> {
        let calls = response.tool_calls.unwrap();
        let replies: Vec<_> = calls
            .iter()
            .map(|call| Message::tool_result_with_name(&call.id, &call.function.name, "ok"))
            .collect();
        let mut messages = vec![Message::assistant_with_tool_calls(response.content, calls)
            .with_reasoning_details(response.reasoning_details.unwrap_or_default())];
        messages.extend(replies);
        // Also prove persistence keeps the opaque state, rather than relying
        // on an in-memory side channel between requests.
        serde_json::from_value(serde_json::to_value(messages).unwrap()).unwrap()
    }

    #[test]
    fn thinking_providers_replay_exact_plain_reasoning_with_provider_and_model_ownership() {
        for config in [
            super::super::providers::zai_config(),
            super::super::providers::kimi_config(),
        ] {
            for reasoning in ["", " first line\n第二行\n  "] {
                let raw = serde_json::json!({
                    "model":"resolved-model-alias", "choices":[{"message":{
                        "content":"", "reasoning_content":reasoning,
                        "tool_calls":[{"id":"call-a","type":"function","function":{"name":"inspect","arguments":"{}"}}]
                    }}]
                });
                let response = OpenAiCompatibleAdapter::chat_response_from_oai(
                    &config.name,
                    &config.id,
                    "requested-model",
                    true,
                    serde_json::from_value(raw).unwrap(),
                )
                .unwrap();
                let history = metadata_history(response);
                let adapter = OpenAiCompatibleAdapter::new(config.clone());
                let wire = serde_json::to_value(
                    adapter
                        .checked_messages("requested-model", &history)
                        .unwrap(),
                )
                .unwrap();
                assert_eq!(wire[0]["reasoning_content"], reasoning);
                assert!(wire[1].get("reasoning_content").is_none());
                let foreign = if config.id == "kimi" {
                    super::super::providers::zai_config()
                } else {
                    super::super::providers::kimi_config()
                };
                for switched in [
                    adapter
                        .checked_messages("different-model", &history)
                        .unwrap(),
                    OpenAiCompatibleAdapter::default()
                        .checked_messages("requested-model", &history)
                        .unwrap(),
                    OpenAiCompatibleAdapter::new(foreign)
                        .checked_messages("requested-model", &history)
                        .unwrap(),
                ] {
                    assert!(serde_json::to_value(switched).unwrap()[0]
                        .get("reasoning_content")
                        .is_none());
                }
            }
        }
    }

    #[test]
    fn thinking_replay_scope_distinguishes_interleaved_from_preserved_thinking() {
        for (config, keeps_prior_turn) in [
            (super::super::providers::zai_config(), false),
            (super::super::providers::kimi_config(), true),
        ] {
            let assistant = |text: &str| {
                Message::assistant(text.to_owned()).with_reasoning_details(
                    response_details(&config.id, "model", &[], Some(text)).unwrap(),
                )
            };
            let history = vec![
                Message::user("previous question".to_owned()),
                assistant("prior thinking"),
                Message::user("current question".to_owned()),
                assistant("current thinking"),
            ];
            let wire = serde_json::to_value(
                OpenAiCompatibleAdapter::new(config)
                    .checked_messages("model", &history)
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(wire[1].get("reasoning_content").is_some(), keeps_prior_turn);
            assert_eq!(wire[3]["reasoning_content"], "current thinking");
        }
    }

    /// Z.ai replays reasoning for the current USER turn. A host reminder is a
    /// user-role message on the wire, not the user's turn, so reasoning from
    /// before it is still replayed.
    #[test]
    fn host_reminders_do_not_move_the_current_turn_boundary() {
        let config = super::super::providers::zai_config();
        let assistant = |text: &str| {
            Message::assistant(text.to_owned()).with_reasoning_details(
                response_details(&config.id, "model", &[], Some(text)).unwrap(),
            )
        };
        let history = vec![
            Message::user("previous question"),
            assistant("prior thinking"),
            Message::user("current question"),
            assistant("draft thinking"),
            Message::host_reminder("verify the saved artifact first"),
            assistant("verification thinking"),
        ];
        let wire = serde_json::to_value(
            OpenAiCompatibleAdapter::new(config.clone())
                .checked_messages("model", &history)
                .unwrap(),
        )
        .unwrap();
        assert!(wire[1].get("reasoning_content").is_none());
        assert_eq!(wire[3]["reasoning_content"], "draft thinking");
        assert_eq!(
            wire[4]["role"], "user",
            "the reminder still rides the user role"
        );
        assert_eq!(wire[5]["reasoning_content"], "verification thinking");
    }

    #[test]
    fn streamed_reasoning_fragments_preserve_empty_fields_unicode_and_line_breaks() {
        let mut reasoning = None;
        let mut content = String::new();
        let mut calls = Vec::new();
        for text in ["", "line one\n", "第二行", "\n  "] {
            let delta: OaiStreamDelta =
                serde_json::from_value(serde_json::json!({"reasoning_content":text})).unwrap();
            apply_stream_delta(
                &delta,
                &mut content,
                &mut calls,
                &mut reasoning,
                &mut |_| {},
            );
            assert!(reasoning.is_some());
        }
        let details = response_details("kimi", "kimi-k3", &calls, reasoning.as_deref()).unwrap();
        let message = Message::assistant(String::new()).with_reasoning_details(details);
        let history: Vec<Message> =
            serde_json::from_value(serde_json::to_value(vec![message]).unwrap()).unwrap();
        let kimi = OpenAiCompatibleAdapter::new(super::super::providers::kimi_config());
        let wire =
            serde_json::to_value(kimi.checked_messages("kimi-k3", &history).unwrap()).unwrap();
        assert_eq!(wire[0]["reasoning_content"], "line one\n第二行\n  ");
        assert_eq!(wire[0]["content"], "");
    }

    #[test]
    fn gemini_plain_tool_signatures_round_trip_only_for_the_owning_provider_and_model() {
        let raw = serde_json::json!({
            "model":"gemini-3.7-flash-actual", "choices":[{"message":{
                "content":"", "tool_calls":[
                    {"id":"call-a","type":"function","function":{"name":"todo_write","arguments":"{}"},"extra_content":{"google":{"thought_signature":"opaque+/a=="}}},
                    {"id":"call-b","type":"function","function":{"name":"inspect","arguments":"{}"}}
                ]
            }}]
        });
        let response = OpenAiCompatibleAdapter::chat_response_from_oai(
            "Google AI",
            "google",
            "gemini-3.7-flash",
            false,
            serde_json::from_value(raw).unwrap(),
        )
        .unwrap();
        let history = metadata_history(response);
        let google = OpenAiCompatibleAdapter::new(super::super::providers::google_config());
        let wire = serde_json::to_value(
            google
                .checked_messages("gemini-3.7-flash", &history)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            wire[0]["tool_calls"][0]["extra_content"]["google"]["thought_signature"],
            "opaque+/a=="
        );
        assert!(wire[0]["tool_calls"][1].get("extra_content").is_none());
        for switched in [
            google.checked_messages("another-gemini", &history).unwrap(),
            OpenAiCompatibleAdapter::default()
                .checked_messages("gemini-3.7-flash", &history)
                .unwrap(),
        ] {
            assert!(!serde_json::to_string(&switched)
                .unwrap()
                .contains("thought_signature"));
        }
    }

    #[test]
    fn gemini_stream_preserves_late_signature_and_parallel_calls_without_indices() {
        let (_, calls, _) = collect_stream_deltas(&[
            r#"{"choices":[{"delta":{"tool_calls":[{"id":"a","function":{"name":"todo_write","arguments":"{}"}},{"id":"b","function":{"name":"inspect","arguments":"{"}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"id":"a","extra_content":{"google":{"thought_signature":"late-signature"}}},{"id":"b","function":{"arguments":"}"}}]}}]}"#,
        ]);
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].function.name, "todo_write");
        assert_eq!(calls[1].function.arguments, "{}");
        assert_eq!(
            calls[0].extra_content.as_ref().unwrap()["google"]["thought_signature"],
            "late-signature"
        );
        assert!(calls[1].extra_content.is_none());
        let details = tool_call_details("google", "gemini-3.7-flash", &calls).unwrap();
        let history = metadata_history(ChatResponse {
            output_limit_reached: false,
            content: String::new(),
            model: "gemini-3.7-flash".into(),
            usage: None,
            tool_calls: Some(
                calls
                    .into_iter()
                    .map(|call| ToolCall {
                        id: call.id,
                        function: ToolCallFunction {
                            name: call.function.name,
                            arguments: call.function.arguments,
                        },
                    })
                    .collect(),
            ),
            fallback: None,
            reasoning_details: Some(details),
        });
        let google = OpenAiCompatibleAdapter::new(super::super::providers::google_config());
        let wire = serde_json::to_value(
            google
                .checked_messages("gemini-3.7-flash", &history)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            wire[0]["tool_calls"][0]["extra_content"]["google"]["thought_signature"],
            "late-signature"
        );
        assert_eq!(wire[0]["tool_calls"][1]["id"], "b");
    }

    /// Parse SSE `data:` payloads and fold their first-choice deltas through
    /// `apply_stream_delta`, recording every callback invocation.
    fn collect_stream_deltas(chunks: &[&str]) -> (String, Vec<OaiToolCall>, Vec<String>) {
        let mut content = String::new();
        let mut tool_calls: Vec<OaiToolCall> = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        let mut reasoning_content = None;
        let mut on_delta = |delta: StreamDelta<'_>| {
            seen.push(match delta {
                StreamDelta::Answer(text) => format!("answer:{text}"),
                StreamDelta::Reasoning(text) => format!("reasoning:{text}"),
                StreamDelta::ToolCallPending(name) => format!("pending:{name}"),
                StreamDelta::ToolCallArguments(fragment) => format!("args:{fragment}"),
                StreamDelta::Progress(content) => format!("progress:{content}"),
                StreamDelta::ProviderRetry(content) => format!("retry:{content}"),
            });
        };
        for raw in chunks {
            let chunk: OaiStreamChunk = serde_json::from_str(raw).expect("chunk should parse");
            apply_stream_delta(
                &chunk.choices[0].delta,
                &mut content,
                &mut tool_calls,
                &mut reasoning_content,
                &mut on_delta,
            );
        }
        (content, tool_calls, seen)
    }

    #[test]
    fn forwards_reasoning_deltas_from_both_dialects_without_touching_content() {
        let (content, tool_calls, seen) = collect_stream_deltas(&[
            // Z.ai / DeepSeek dialect.
            r#"{"choices":[{"delta":{"reasoning_content":"Let me think. "}}]}"#,
            // OpenRouter dialect.
            r#"{"choices":[{"delta":{"reasoning":"The user wants a sheet."}}]}"#,
            r#"{"choices":[{"delta":{"content":"Here is the plan."}}]}"#,
        ]);

        assert_eq!(
            seen,
            vec![
                "reasoning:Let me think. ",
                "reasoning:The user wants a sheet.",
                "answer:Here is the plan.",
            ]
        );
        // Reasoning is preview-only: the returned content excludes it.
        assert_eq!(content, "Here is the plan.");
        assert!(tool_calls.is_empty());
    }

    #[test]
    fn emits_tool_call_pending_once_per_call() {
        let (content, tool_calls, seen) = collect_stream_deltas(&[
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call-1","function":{"name":"spreadsheet_model_apply","arguments":"{\"ops\""}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"spreadsheet_model_apply","arguments":":[]}"}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"id":"call-2","function":{"name":"artifact_verify","arguments":"{}"}}]}}]}"#,
        ]);

        // One pending notification per tool call, on the first named
        // fragment only — repeated names never re-fire. Every argument
        // fragment is forwarded so the stall clock sees the model working.
        assert_eq!(
            seen,
            vec![
                "pending:spreadsheet_model_apply",
                "args:{\"ops\"",
                "args::[]}",
                "pending:artifact_verify",
                "args:{}",
            ]
        );
        assert_eq!(content, "");
        assert_eq!(tool_calls.len(), 2);
        assert_eq!(tool_calls[0].id, "call-1");
        assert_eq!(tool_calls[0].function.arguments, "{\"ops\":[]}");
        assert_eq!(tool_calls[1].function.name, "artifact_verify");
    }

    /// 3D-7: run_bd04f88a and run_55a121a8 died on a TPM 429 at most 4.8 s
    /// short of the wait OpenAI stated in its message. The message hint is
    /// now the backoff's floor. Mutation-checked: dropping the message
    /// fallback in `retry_after_from_error_body` turns this red.
    #[test]
    fn reads_openai_try_again_in_hint_from_the_error_message() {
        let tpm = |wait: &str| {
            serde_json::json!({ "error": {
                "message": format!("Rate limit reached for gpt-5.6-sol in organization org-test on tokens per min (TPM): Limit 500000, Used 263517, Requested 276593. Please try again in {wait}. Visit https://platform.openai.com/account/rate-limits to learn more."),
                "type": "tokens",
                "param": null,
                "code": "rate_limit_exceeded",
            }})
            .to_string()
        };
        let hint = OpenAiCompatibleAdapter::retry_after_from_error_body;
        assert_eq!(hint(&tpm("4.813s")), Some(Duration::from_millis(4813)));
        assert_eq!(hint(&tpm("250ms")), Some(Duration::from_millis(250)));
        assert_eq!(hint(&tpm("1m30s")), Some(Duration::from_secs(90)));
        // The Responses stream's `error` event carries the same prose.
        let event = serde_json::json!({
            "type": "error",
            "code": "rate_limit_exceeded",
            "message": "Used 347772, Requested 170991. Please try again in 2.251s.",
        });
        assert_eq!(hint(&event.to_string()), Some(Duration::from_millis(2251)));
        // The hint raises the first wait from 1 s to the stated deficit.
        assert_eq!(
            OpenAiCompatibleAdapter::retry_delay(0, None, hint(&tpm("4.813s"))),
            Ok(Duration::from_millis(4813))
        );
        for unreadable in ["soon", "5", "3d", "1.2.3s", "s"] {
            assert_eq!(hint(&tpm(unreadable)), None, "{unreadable}");
        }
        assert_eq!(
            hint(r#"{"error":{"message":"Please try again later."}}"#),
            None
        );
        // A structured retryDelay outranks the prose.
        assert_eq!(
            hint(r#"{"error":{"message":"try again in 9s","details":[{"retryDelay":"2.5s"}]}}"#),
            Some(Duration::from_millis(2500))
        );
    }

    #[test]
    fn extracts_retry_delay_from_google_error_details() {
        let raw = r#"{
          "error": {
            "code": 503,
            "details": [
              {
                "@type": "type.googleapis.com/google.rpc.RetryInfo",
                "retryDelay": "2.5s"
              }
            ]
          }
        }"#;

        assert_eq!(
            OpenAiCompatibleAdapter::retry_after_from_error_body(raw),
            Some(Duration::from_millis(2500))
        );
    }
}
