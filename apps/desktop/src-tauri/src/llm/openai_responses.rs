//! OpenAI Responses surface (`/v1/responses`) for models that refuse function
//! tools on Chat Completions; the catalog's `api_surface` names them. GPT-5.6
//! was the first: it reasons by default and 400s when tools ride
//! `/v1/chat/completions` ("use /v1/responses or set reasoning_effort to
//! 'none'", verified live 2026-08-20).
//!
//! Stateless: every request replays the run history as typed input items with
//! `store: false`. Reasoning survives between tool turns as encrypted
//! reasoning items carried on the assistant history message
//! (`Message::reasoning_details`) and replayed ahead of the function calls
//! they produced. Reasoning summaries stream as `StreamDelta::Reasoning`, so
//! OpenAI models finally feed the trace's Thinking rows.

use super::openai_compat::{
    missing_api_key_error, OpenAiCompatibleAdapter, ProviderRetryStopped, RequestSurface,
    MAX_CHAT_ATTEMPTS, MAX_ERROR_DETAIL_CHARS,
};
use super::traits::{
    ChatResponse, ImageContent, Message, MessageRole, StreamDelta, ToolCall, ToolCallFunction,
    ToolDefinition, Usage,
};
use super::{provider_error_code, requires_account_action};
use crate::model_catalog::{ApiSurface, ReasoningEffort};
use reqwest::header::RETRY_AFTER;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fmt;
use tokio::time::{sleep, timeout_at, Duration, Instant};

mod chatgpt_plan;
pub(super) use chatgpt_plan::ChatGptPlanAdapter;

const RESPONSES_MAX_OUTPUT_TOKENS: u32 = 32_768;
const RESPONSES_FIRST_OUTPUT_TIMEOUT: Duration = Duration::from_secs(120);
const RESPONSES_TOTAL_TIMEOUT: Duration = Duration::from_secs(300);

/// A bounded terminal failure for a Responses stream. The agent loop treats
/// this differently from a transient transport error: retrying the identical
/// request without streaming would hide progress and double the user's wait.
#[derive(Debug)]
pub struct ResponsesTimeoutError {
    message: String,
}

impl ResponsesTimeoutError {
    fn first_output(waited: Duration) -> Self {
        Self {
            message: format!("OpenAI Responses API produced no model output for {} seconds. Try again or choose another model.", waited.as_secs()),
        }
    }

    fn total(limit: Duration) -> Self {
        Self {
            message: format!("OpenAI Responses API exceeded the {} minute turn limit. Try again or choose another model.", limit.as_secs() / 60),
        }
    }
}

impl fmt::Display for ResponsesTimeoutError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for ResponsesTimeoutError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ResponsesPolicy {
    /// `None` for a model that takes no reasoning options.
    reasoning_effort: Option<ReasoningEffort>,
    max_output_tokens: u32,
}

fn responses_policy(model: &str, chosen: Option<ReasoningEffort>) -> ResponsesPolicy {
    let allowance = ReasoningEffort::output_allowance(chosen, RESPONSES_MAX_OUTPUT_TOKENS);
    match crate::model_catalog::model_facts("openai", model) {
        Some(facts) => ResponsesPolicy {
            reasoning_effort: chosen.or(facts.reasoning_effort),
            max_output_tokens: facts
                .max_output_tokens
                .map_or(allowance, |limit| limit.min(allowance)),
        },
        // Only the eval runner sends an unlisted id here: the dated snapshot
        // of a reasoning model.
        None => ResponsesPolicy {
            reasoning_effort: Some(ReasoningEffort::Medium),
            max_output_tokens: RESPONSES_MAX_OUTPUT_TOKENS,
        },
    }
}

/// Tag on `Message::reasoning_details` entries owned by this surface — the
/// same shape GlassRouter's Responses adapter emits and echoes on its chat
/// surface, so Pro-routed and BYOK histories stay interchangeable.
const REASONING_DETAIL_TYPE: &str = "openai_responses_reasoning";

/// Whether the catalog serves this OpenAI model over `/v1/responses`.
/// Provider identity is checked separately by the dispatcher, so Azure,
/// custom, and other OpenAI-compatible providers stay on their configured
/// Chat Completions surface.
pub fn model_uses_responses_surface(model: &str) -> bool {
    crate::model_catalog::model_facts("openai", model)
        .is_some_and(|facts| facts.api_surface == Some(ApiSurface::OpenaiResponses))
}

impl OpenAiCompatibleAdapter {
    pub async fn chat_responses(
        &self,
        model: &str,
        api_key: Option<&str>,
        base_url: Option<&str>,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
    ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
        self.chat_responses_budgeted(model, api_key, base_url, messages, tools, None)
            .await
    }
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn chat_responses_budgeted(
        &self,
        model: &str,
        api_key: Option<&str>,
        base_url: Option<&str>,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
        spending: Option<&crate::spending::SpendingScope>,
    ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
        if self.config.requires_api_key && api_key.is_none() {
            return Err(missing_api_key_error(&self.config).into());
        }
        let base_url = base_url.unwrap_or(&self.config.default_base_url);
        let url = format!("{}/responses", base_url);
        let mut body = build_responses_body(model, &messages, tools, false, self.effort_for(model));

        let mut attempt = 0_u8;
        let (response, _eval_reservation, _product_reservation) = loop {
            #[cfg(feature = "eval-runner")]
            let reservation =
                crate::eval_budget::reserve(&self.client, api_key, &url, &mut body).await?;
            #[cfg(not(feature = "eval-runner"))]
            let reservation = None::<String>;
            let product_admission =
                super::budgeted::prepare_attempt(spending, &self.client, api_key, &url, &mut body)
                    .await;
            #[cfg(feature = "eval-runner")]
            let product_admission = crate::eval_budget::after_product_admission(
                reservation.as_deref(),
                product_admission,
            );
            let product_reservation = product_admission?;
            let response = match self.build_request(&url, api_key).json(&body).send().await {
                Ok(response) => response,
                Err(error) => {
                    if super::transport_error::is_pre_response(&error) {
                        if let Some(permit) = &product_reservation {
                            permit
                                .not_sent()
                                .map_err(crate::spending::enforcement_error)?;
                        }
                    }
                    super::transport_error::wait_before_resend(
                        &self.config.name,
                        "Responses request",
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
                break (response, reservation, product_reservation);
            }

            let status = response.status();
            let header_retry_after = Self::retry_after_header(response.headers().get(RETRY_AFTER));
            let error_text = response.text().await?;
            let body_retry_after = Self::retry_after_from_error_body(&error_text);
            // Scrubbed like the error it returns: a provider may echo the
            // key, and this line reaches the log file reports quote.
            tracing::warn!(
                "{} Responses API error (HTTP {}, attempt {}): {}",
                self.config.name,
                status,
                attempt + 1,
                super::redact::bounded(&error_text, api_key, MAX_ERROR_DETAIL_CHARS)
            );

            // Reasoning summaries need an OpenAI-verified organization; drop
            // the summary request and carry on rather than failing the run.
            // Can only fire once: the strip removes the field the guard reads.
            if status.as_u16() == 400
                && has_reasoning_summary(&body)
                && is_reasoning_summary_rejection(&error_text)
            {
                strip_reasoning_summary(&mut body);
                continue;
            }

            if attempt + 1 < MAX_CHAT_ATTEMPTS
                && Self::should_retry_chat_failure(status, &error_text)
            {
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

            return Err(self.http_error(RequestSurface::Plain, status, &error_text, api_key));
        };

        let raw: Value = response.json().await.map_err(|error| {
            super::transport_error::describe(
                &self.config.name,
                "Responses response",
                error,
                api_key,
            )
        })?;
        let output = raw
            .get("output")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let parsed = parse_output_items(&output, model);
        let response_model = raw
            .get("model")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .unwrap_or(model)
            .to_string();
        let usage = usage_from_value(raw.get("usage"));
        if let Some(permit) = &_product_reservation {
            permit
                .settle(usage.as_ref())
                .map_err(crate::spending::enforcement_error)?;
        }
        #[cfg(feature = "eval-runner")]
        crate::eval_budget::settle(_eval_reservation.as_deref(), usage.as_ref())?;
        let status = raw
            .get("status")
            .and_then(Value::as_str)
            .map(str::to_string);
        let incomplete_reason = raw
            .get("incomplete_details")
            .and_then(|details| details.get("reason"))
            .and_then(Value::as_str)
            .map(str::to_string);
        finalize_chat_response(
            &self.config.name,
            response_model,
            parsed,
            usage,
            status.as_deref(),
            incomplete_reason.as_deref(),
        )
    }

    /// Streaming Responses chat with full tool-call support, mirroring
    /// [`Self::chat_streamed`]'s contract: kind-tagged deltas are forwarded as
    /// they arrive and the complete response is returned at the end. The
    /// `response.completed` payload — which carries the full final output —
    /// is adopted as the source of truth over the delta assembly. Temporary
    /// rate-limit rejections retry only before model output, within the same
    /// bounded attempt budget. They never trigger a plain-request fallback.
    pub async fn chat_streamed_responses(
        &self,
        model: &str,
        api_key: Option<&str>,
        base_url: Option<&str>,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
        on_delta: &mut (dyn for<'a> FnMut(StreamDelta<'a>) + Send),
    ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
        self.chat_streamed_responses_budgeted(
            model, api_key, base_url, messages, tools, on_delta, None,
        )
        .await
    }
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn chat_streamed_responses_budgeted(
        &self,
        model: &str,
        api_key: Option<&str>,
        base_url: Option<&str>,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
        on_delta: &mut (dyn for<'a> FnMut(StreamDelta<'a>) + Send),
        spending: Option<&crate::spending::SpendingScope>,
    ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
        if self.config.requires_api_key && api_key.is_none() {
            return Err(missing_api_key_error(&self.config).into());
        }
        let base_url = base_url.unwrap_or(&self.config.default_base_url);
        let url = format!("{}/responses", base_url);
        let effort = self.effort_for(model);
        let waits = ReasoningEffort::wait_multiplier(effort);
        let total_limit = RESPONSES_TOTAL_TIMEOUT * waits;
        let mut body = build_responses_body(model, &messages, tools, true, effort);

        let mut attempt = 0;
        let turn_deadline = Instant::now() + total_limit;
        'retry: loop {
            if Instant::now() >= turn_deadline {
                return Err(ResponsesTimeoutError::total(total_limit).into());
            }
            let (response, _eval_reservation, _product_reservation) = loop {
                #[cfg(feature = "eval-runner")]
                let reservation =
                    crate::eval_budget::reserve(&self.client, api_key, &url, &mut body).await?;
                #[cfg(not(feature = "eval-runner"))]
                let reservation = None::<String>;
                let product_admission = super::budgeted::prepare_attempt(
                    spending,
                    &self.client,
                    api_key,
                    &url,
                    &mut body,
                )
                .await;
                #[cfg(feature = "eval-runner")]
                let product_admission = crate::eval_budget::after_product_admission(
                    reservation.as_deref(),
                    product_admission,
                );
                let product_reservation = product_admission?;
                let response = match self.build_request(&url, api_key).json(&body).send().await {
                    Ok(response) => response,
                    Err(error) => {
                        if super::transport_error::is_pre_response(&error) {
                            if let Some(permit) = &product_reservation {
                                permit
                                    .not_sent()
                                    .map_err(crate::spending::enforcement_error)?;
                            }
                        }
                        super::transport_error::wait_before_resend(
                            &self.config.name,
                            "Responses request",
                            error,
                            &mut attempt,
                            api_key,
                            on_delta,
                        )
                        .await?;
                        continue 'retry;
                    }
                };
                if response.status().is_success() {
                    break (response, reservation, product_reservation);
                }
                let status = response.status();
                let header_retry_after =
                    Self::retry_after_header(response.headers().get(RETRY_AFTER));
                let error_text = response.text().await?;
                if status.as_u16() == 400
                    && has_reasoning_summary(&body)
                    && is_reasoning_summary_rejection(&error_text)
                {
                    strip_reasoning_summary(&mut body);
                    continue;
                }
                if status == reqwest::StatusCode::TOO_MANY_REQUESTS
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
                    continue 'retry;
                }
                return Err(self.http_error(
                    RequestSurface::Streamed,
                    status,
                    &error_text,
                    api_key,
                ));
            };

            let response_retry_after =
                Self::retry_after_header(response.headers().get(RETRY_AFTER));
            let mut state = self
                .read_responses_stream(response, model, api_key, turn_deadline, on_delta)
                .await?;

            #[cfg(feature = "eval-runner")]
            if state.terminal && state.error.is_none() {
                crate::eval_budget::settle(_eval_reservation.as_deref(), state.usage.as_ref())?;
            }
            if state.terminal && state.error.is_none() {
                if let Some(permit) = &_product_reservation {
                    permit
                        .settle(state.usage.as_ref())
                        .map_err(crate::spending::enforcement_error)?;
                }
            }
            if let Some(error) = state.error.take() {
                if !state.content.is_empty() {
                    let detail = super::redact::bounded(&error, api_key, MAX_ERROR_DETAIL_CHARS);
                    return Err(super::IncompleteReply::new(
                        &self.config.name,
                        &detail,
                        state.content,
                    )
                    .into());
                }
                if let Some(reason) = state.automatic_replay_stop_reason() {
                    return Err(ProviderRetryStopped::new(
                        &self.config.name,
                        &error,
                        reason,
                        api_key,
                    )
                    .into());
                }
                if state.rate_limited {
                    self.wait_before_stream_retry(
                        &mut attempt,
                        &error,
                        response_retry_after,
                        state.retry_after,
                        api_key,
                        on_delta,
                    )
                    .await?;
                    continue 'retry;
                }
                return Err(format!(
                    "{} API error: {}",
                    self.config.name,
                    super::redact::bounded(&error, api_key, MAX_ERROR_DETAIL_CHARS)
                )
                .into());
            }
            if !state.terminal {
                return Err(super::IncompleteReply::new(
                    &self.config.name,
                    "stream ended before its terminal response",
                    state.content,
                )
                .into());
            }
            return finalize_chat_response(
                &self.config.name,
                state.response_model,
                ParsedOutput {
                    refused: state.refused,
                    content: state.content,
                    tool_calls: state.tool_calls,
                    reasoning_details: state.reasoning_details,
                },
                state.usage,
                state.status.as_deref(),
                state.incomplete_reason.as_deref(),
            );
        }
    }

    /// Read one accepted Responses stream to its terminal event, forwarding
    /// deltas as they arrive. A stream that closes early comes back with
    /// `terminal` unset: the caller decides what that means.
    async fn read_responses_stream(
        &self,
        response: reqwest::Response,
        model: &str,
        api_key: Option<&str>,
        turn_deadline: Instant,
        on_delta: &mut (dyn for<'a> FnMut(StreamDelta<'a>) + Send),
    ) -> Result<ResponsesStreamState, Box<dyn std::error::Error + Send + Sync>> {
        use futures::StreamExt;
        let mut byte_stream = response.bytes_stream();
        // Event routing reads the JSON body's `type` field, so the
        // `event:` lines are ignorable, same as the Anthropic adapter.
        let mut lines = super::sse::SseLines::default();
        let mut state = ResponsesStreamState::new(model);
        let started_at = Instant::now();
        let waits = ReasoningEffort::wait_multiplier(self.effort_for(model));
        let first_output_limit = RESPONSES_FIRST_OUTPUT_TIMEOUT * waits;
        let total_limit = RESPONSES_TOTAL_TIMEOUT * waits;
        let first_output_deadline = started_at + first_output_limit;

        'outer: loop {
            let deadline = if state.has_model_output() {
                turn_deadline
            } else {
                first_output_deadline.min(turn_deadline)
            };
            let next = timeout_at(deadline, byte_stream.next())
                .await
                .map_err(|_| {
                    Box::new(if state.has_model_output() {
                        ResponsesTimeoutError::total(total_limit)
                    } else {
                        ResponsesTimeoutError::first_output(first_output_limit)
                    }) as Box<dyn std::error::Error + Send + Sync>
                })?;
            let Some(chunk_result) = next else {
                break;
            };
            let chunk = chunk_result.map_err(|error| {
                let detail = super::transport_error::describe(
                    &self.config.name,
                    "Responses stream",
                    error,
                    api_key,
                );
                super::IncompleteReply::stream_read_error(
                    &self.config.name,
                    detail,
                    &mut state.content,
                )
            })?;
            lines.push(&chunk);
            while let Some(data) = lines.next_data(&self.config.name) {
                let data = data.map_err(|detail| {
                    super::IncompleteReply::stream_read_error(
                        &self.config.name,
                        detail,
                        &mut state.content,
                    )
                })?;
                if data.trim().is_empty() {
                    continue;
                }
                if data.trim() == "[DONE]" {
                    break 'outer;
                }
                let event = serde_json::from_str::<Value>(&data).map_err(|_| {
                    super::IncompleteReply::new(
                        &self.config.name,
                        "invalid Responses stream event",
                        std::mem::take(&mut state.content),
                    )
                })?;
                apply_responses_event(&event, &mut state, on_delta);
                if state.terminal {
                    break 'outer;
                }
            }
        }
        Ok(state)
    }
}

fn build_responses_body(
    model: &str,
    messages: &[Message],
    tools: Option<&[ToolDefinition]>,
    stream: bool,
    chosen_effort: Option<ReasoningEffort>,
) -> Value {
    let policy = responses_policy(model, chosen_effort);
    let mut body = json!({
        "model": model,
        "input": build_input_items(messages, model),
        "stream": stream,
        "max_output_tokens": policy.max_output_tokens,
        // Stateless: encrypted reasoning content is only served for unstored
        // responses, and the run ledger is this app's source of truth anyway.
        "store": false,
    });
    if let Some(effort) = policy.reasoning_effort {
        body["include"] = json!(["reasoning.encrypted_content"]);
        body["reasoning"] = json!({ "effort": effort.as_str(), "summary": "auto" });
    }
    if let Some(tools) = build_tools(tools) {
        body["tools"] = Value::Array(tools);
    }
    body
}

fn build_input_items(messages: &[Message], model: &str) -> Vec<Value> {
    let mut items = Vec::with_capacity(messages.len());
    // Image-bearing tool results become a synthetic user message, queued so
    // it never lands between two function_call_output items of one parallel
    // batch (mirrors the chat adapter's pending-images rule).
    let mut pending_images: Vec<Value> = Vec::new();
    for message in messages {
        if !matches!(message.role, MessageRole::Tool) {
            items.append(&mut pending_images);
        }
        match message.role {
            MessageRole::System => {
                items.push(json!({ "role": "developer", "content": message.content }));
            }
            MessageRole::User => {
                items.push(json!({ "role": "user", "content": user_content(message) }));
            }
            MessageRole::Assistant => {
                // Reasoning items must precede the function calls they
                // produced.
                for detail in message.reasoning_details.as_deref().unwrap_or(&[]) {
                    if let Some(item) = reasoning_item_from_detail(detail, model) {
                        items.push(item);
                    }
                }
                if !message.content.is_empty() {
                    items.push(json!({
                        "role": "assistant",
                        "content": [{ "type": "output_text", "text": message.content }],
                    }));
                }
                for call in message.tool_calls.as_deref().unwrap_or(&[]) {
                    items.push(json!({
                        "type": "function_call",
                        "call_id": call.id,
                        "name": call.function.name,
                        "arguments": call.function.arguments,
                    }));
                }
            }
            MessageRole::Tool => {
                items.push(json!({
                    "type": "function_call_output",
                    "call_id": message.tool_call_id.as_deref().unwrap_or_default(),
                    "output": message.content,
                }));
                if let Some(images) = message.images.as_deref().filter(|list| !list.is_empty()) {
                    pending_images.push(synthetic_image_message(
                        message.tool_call_id.as_deref().unwrap_or_default(),
                        images,
                    ));
                }
            }
        }
    }
    items.append(&mut pending_images);
    items
}

fn user_content(message: &Message) -> Value {
    let images = message.images.as_deref().unwrap_or(&[]);
    if images.is_empty() {
        return Value::String(message.content.clone());
    }
    let mut parts = Vec::new();
    if !message.content.is_empty() {
        parts.push(json!({ "type": "input_text", "text": message.content }));
    }
    parts.extend(images.iter().map(input_image_part));
    Value::Array(parts)
}

fn input_image_part(image: &ImageContent) -> Value {
    json!({
        "type": "input_image",
        "image_url": format!("data:{};base64,{}", image.media_type, image.data),
    })
}

fn synthetic_image_message(tool_call_id: &str, images: &[ImageContent]) -> Value {
    let mut parts = vec![json!({
        "type": "input_text",
        "text": format!("Rendered image output from tool call {tool_call_id}:"),
    })];
    parts.extend(images.iter().map(input_image_part));
    json!({ "role": "user", "content": parts })
}

fn reasoning_item_from_detail(detail: &Value, model: &str) -> Option<Value> {
    let object = detail.as_object()?;
    if object.get("type").and_then(Value::as_str) != Some(REASONING_DETAIL_TYPE) {
        return None;
    }
    // Encrypted reasoning content is only valid for the model that produced
    // it — a mid-session model switch must not replay another model's items
    // (the request would 400 with no repair path). Untagged entries predate
    // the model stamp and replay as before.
    if let Some(producer) = object.get("model").and_then(Value::as_str) {
        if producer != model {
            return None;
        }
    }
    let id = object.get("id").and_then(Value::as_str)?;
    let encrypted = object.get("encrypted_content").and_then(Value::as_str)?;
    Some(json!({
        "type": "reasoning",
        "id": id,
        "summary": object.get("summary").cloned().unwrap_or_else(|| json!([])),
        "encrypted_content": encrypted,
    }))
}

fn build_tools(tools: Option<&[ToolDefinition]>) -> Option<Vec<Value>> {
    tools.map(|list| {
        list.iter()
            .map(|tool| {
                // The Responses tool shape is flat — no nested `function`.
                // Our shared schemas use optional properties and open objects.
                // Responses may normalize an omitted `strict` into strict mode,
                // making optional fields (e.g. inspect.documentation) required.
                // Keep the same schema semantics as the other provider adapters.
                json!({
                    "type": "function",
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.parameters,
                    "strict": false,
                })
            })
            .collect()
    })
}

fn has_reasoning_summary(body: &Value) -> bool {
    body.get("reasoning")
        .and_then(|reasoning| reasoning.get("summary"))
        .is_some()
}

fn strip_reasoning_summary(body: &mut Value) {
    let mut empty = false;
    if let Some(reasoning) = body.get_mut("reasoning").and_then(Value::as_object_mut) {
        reasoning.remove("summary");
        empty = reasoning.is_empty();
    }
    if empty {
        if let Some(object) = body.as_object_mut() {
            object.remove("reasoning");
        }
    }
}

fn is_reasoning_summary_rejection(error_text: &str) -> bool {
    let lower = error_text.to_ascii_lowercase();
    // "summar" covers both "summary" and "summaries" in upstream wording.
    lower.contains("summar")
        && (lower.contains("verif")
            || lower.contains("not supported")
            || lower.contains("unsupported")
            || lower.contains("invalid"))
}

#[derive(Default)]
struct ParsedOutput {
    refused: bool,
    content: String,
    tool_calls: Vec<ToolCall>,
    reasoning_details: Vec<Value>,
}

/// The `phase` OpenAI puts on a GPT-5.4-and-later assistant message to mark
/// a status update that does not end the turn; the turn's answer carries
/// `final_answer`. Commentary is never the answer: it streams to the
/// Thinking display and stays out of `content`; glued to the answer, a turn
/// with both read as the reply written twice.
const COMMENTARY_PHASE: &str = "commentary";
/// Joins the text of separate answer message items. Glued, the last word of
/// one item ran straight into the first word of the next.
const MESSAGE_ITEM_SEPARATOR: &str = "\n\n";

fn is_commentary(message_item: &Value) -> bool {
    message_item.get("phase").and_then(Value::as_str) == Some(COMMENTARY_PHASE)
}

fn parse_output_items(output: &[Value], model: &str) -> ParsedOutput {
    let mut parsed = ParsedOutput::default();
    for item in output {
        match item.get("type").and_then(Value::as_str) {
            Some("message") => {
                if is_commentary(item) {
                    continue;
                }
                let parts = item
                    .get("content")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let mut text = String::new();
                for part in parts {
                    match part.get("type").and_then(Value::as_str) {
                        Some("output_text") | Some("text") => {
                            if let Some(part_text) = part.get("text").and_then(Value::as_str) {
                                text.push_str(part_text);
                            }
                        }
                        Some("refusal") => {
                            parsed.refused = true;
                            if let Some(refusal) = part.get("refusal").and_then(Value::as_str) {
                                text.push_str(refusal);
                            }
                        }
                        _ => {}
                    }
                }
                if !text.is_empty() && !parsed.content.is_empty() {
                    parsed.content.push_str(MESSAGE_ITEM_SEPARATOR);
                }
                parsed.content.push_str(&text);
            }
            Some("function_call") => {
                let name = item.get("name").and_then(Value::as_str).unwrap_or_default();
                if name.is_empty() {
                    continue;
                }
                let call_id = item
                    .get("call_id")
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty())
                    .or_else(|| item.get("id").and_then(Value::as_str))
                    .unwrap_or_default();
                parsed.tool_calls.push(ToolCall {
                    id: call_id.to_string(),
                    function: ToolCallFunction {
                        name: name.to_string(),
                        arguments: item
                            .get("arguments")
                            .and_then(Value::as_str)
                            .unwrap_or("{}")
                            .to_string(),
                    },
                });
            }
            Some("reasoning") => {
                if let (Some(id), Some(encrypted)) = (
                    item.get("id").and_then(Value::as_str),
                    item.get("encrypted_content").and_then(Value::as_str),
                ) {
                    parsed.reasoning_details.push(json!({
                        "type": REASONING_DETAIL_TYPE,
                        "id": id,
                        // Stamped with the requesting model id so a
                        // mid-session model switch never replays another
                        // model's encrypted content.
                        "model": model,
                        "summary": item.get("summary").cloned().unwrap_or_else(|| json!([])),
                        "encrypted_content": encrypted,
                    }));
                }
            }
            _ => {}
        }
    }
    parsed
}

fn usage_from_value(value: Option<&Value>) -> Option<Usage> {
    let usage = value?.as_object()?;
    let prompt = u32::try_from(usage.get("input_tokens").and_then(Value::as_u64)?).ok()?;
    let completion = u32::try_from(usage.get("output_tokens").and_then(Value::as_u64)?).ok()?;
    let total = usage
        .get("total_tokens")
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .unwrap_or_else(|| prompt.saturating_add(completion));
    Some(Usage {
        prompt_tokens: prompt,
        completion_tokens: completion,
        total_tokens: total,
        cached_prompt_tokens: usage
            .get("input_tokens_details")
            .and_then(|details| details.get("cached_tokens"))
            .and_then(Value::as_u64)
            .and_then(|value| u32::try_from(value).ok()),
        cache_write_prompt_tokens: None,
    })
}

fn finalize_chat_response(
    provider_name: &str,
    response_model: String,
    parsed: ParsedOutput,
    usage: Option<Usage>,
    status: Option<&str>,
    incomplete_reason: Option<&str>,
) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
    if parsed.refused {
        return Err(super::IncompleteReply::new(
            provider_name,
            "provider refused the request",
            parsed.content,
        )
        .into());
    }
    let limited = status == Some("incomplete") && incomplete_reason == Some("max_output_tokens");
    if !limited && (status != Some("completed") || incomplete_reason.is_some()) {
        let reason = incomplete_reason
            .or(status)
            .unwrap_or("missing response status");
        return Err(super::IncompleteReply::new(
            provider_name,
            &super::redact::bounded(reason, None, 96),
            parsed.content,
        )
        .into());
    }
    let tool_calls: Vec<ToolCall> = parsed
        .tool_calls
        .into_iter()
        .filter(|call| !call.function.name.is_empty())
        .collect();
    if parsed.content.trim().is_empty()
        && tool_calls.is_empty()
        && incomplete_reason != Some("max_output_tokens")
    {
        let finish_reason = match incomplete_reason {
            Some("max_output_tokens") => Some("length"),
            Some(other) => Some(other),
            None => status,
        };
        return Err(OpenAiCompatibleAdapter::empty_assistant_text_error(
            provider_name,
            &response_model,
            finish_reason,
            None,
        )
        .into());
    }
    Ok(ChatResponse {
        output_limit_reached: incomplete_reason == Some("max_output_tokens"),
        content: parsed.content,
        model: response_model,
        usage,
        tool_calls: if tool_calls.is_empty() {
            None
        } else {
            Some(tool_calls)
        },
        fallback: None,
        reasoning_details: if parsed.reasoning_details.is_empty() {
            None
        } else {
            Some(parsed.reasoning_details)
        },
    })
}

struct ResponsesStreamState {
    refused: bool,
    content: String,
    tool_calls: Vec<ToolCall>,
    reasoning_details: Vec<Value>,
    tool_index_by_item: HashMap<String, usize>,
    /// Message items whose `phase` is commentary, by stream item key.
    commentary_items: HashSet<String>,
    /// Stream key of the message item the last text delta belonged to, so a
    /// new item's text starts on its own paragraph.
    text_item: Option<String>,
    /// The model id the request named — stamps captured reasoning details.
    /// Distinct from `response_model`, which the terminal payload may
    /// rewrite to a dated snapshot id.
    requested_model: String,
    response_model: String,
    usage: Option<Usage>,
    status: Option<String>,
    incomplete_reason: Option<String>,
    error: Option<String>,
    /// The structured code behind `error`, when the event carried one.
    error_code: Option<String>,
    rate_limited: bool,
    account_action_required: bool,
    retry_after: Option<Duration>,
    terminal: bool,
    streamed_reasoning: bool,
    streamed_answer: bool,
    progress_announced: bool,
}

impl ResponsesStreamState {
    fn new(model: &str) -> Self {
        Self {
            refused: false,
            content: String::new(),
            tool_calls: Vec::new(),
            reasoning_details: Vec::new(),
            tool_index_by_item: HashMap::new(),
            commentary_items: HashSet::new(),
            text_item: None,
            requested_model: model.to_string(),
            response_model: model.to_string(),
            usage: None,
            status: None,
            incomplete_reason: None,
            error: None,
            error_code: None,
            rate_limited: false,
            account_action_required: false,
            retry_after: None,
            terminal: false,
            streamed_reasoning: false,
            streamed_answer: false,
            progress_announced: false,
        }
    }

    fn has_model_output(&self) -> bool {
        self.streamed_answer
            || self.streamed_reasoning
            || !self.tool_calls.is_empty()
            || !self.reasoning_details.is_empty()
    }

    fn automatic_replay_stop_reason(&self) -> Option<&'static str> {
        if self.account_action_required {
            Some(RequestSurface::Streamed.account_action_reason())
        } else if self.rate_limited && self.has_model_output() {
            Some("The provider rate-limited a response after model output began. GlassWork did not replay that response; wait for the limit to reset before continuing.")
        } else {
            None
        }
    }
}

/// Fold one Responses stream event into the accumulating state, forwarding
/// kind-tagged fragments to `on_delta`. Reasoning summaries are preview-only
/// and never land in `content`; a tool call's pending notification fires
/// exactly once, on its `output_item.added`. Split from
/// `chat_streamed_responses` so the fan-out is unit-testable.
fn apply_responses_event(
    event: &Value,
    state: &mut ResponsesStreamState,
    on_delta: &mut (dyn for<'a> FnMut(StreamDelta<'a>) + Send),
) {
    let event_type = event
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    match event_type {
        "response.created" | "response.queued" | "response.in_progress" => {
            if !state.progress_announced {
                state.progress_announced = true;
                on_delta(StreamDelta::Progress(
                    "OpenAI accepted the request; waiting for the first model output...",
                ));
            }
        }
        "response.output_text.delta" | "response.refusal.delta" => {
            state.refused |= event_type == "response.refusal.delta";
            if let Some(text) = event
                .get("delta")
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
            {
                forward_message_text(state, stream_item_key(event), text, on_delta);
            }
        }
        "response.output_text.done" | "response.refusal.done" => {
            state.refused |= event_type == "response.refusal.done";
            let key = stream_item_key(event);
            // The done event repeats text its deltas already carried.
            let already_streamed = match &key {
                Some(_) => key == state.text_item,
                None => state.streamed_answer,
            };
            if already_streamed {
                return;
            }
            let text = event
                .get("text")
                .or_else(|| event.get("refusal"))
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty());
            if let Some(text) = text {
                forward_message_text(state, key, text, on_delta);
            }
        }
        "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
            if let Some(text) = event
                .get("delta")
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
            {
                state.streamed_reasoning = true;
                on_delta(StreamDelta::Reasoning(text));
            }
        }
        // Summary parts are separate paragraphs; without a separator the
        // first word of part N+1 runs straight into the last word of part N
        // in the Thinking display.
        "response.reasoning_summary_part.added" => {
            if state.streamed_reasoning {
                on_delta(StreamDelta::Reasoning("\n\n"));
            }
        }
        "response.reasoning_summary_text.done" | "response.reasoning_text.done" => {
            if state.streamed_reasoning {
                return;
            }
            if let Some(text) = event
                .get("text")
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
            {
                state.streamed_reasoning = true;
                on_delta(StreamDelta::Reasoning(text));
            }
        }
        "response.output_item.added" => {
            let Some(item) = event.get("item") else {
                return;
            };
            if item.get("type").and_then(Value::as_str) == Some("message") && is_commentary(item) {
                let key = item
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| output_index_key(event));
                if let Some(key) = key {
                    state.commentary_items.insert(key);
                }
                return;
            }
            if item.get("type").and_then(Value::as_str) != Some("function_call") {
                return;
            }
            let name = item.get("name").and_then(Value::as_str).unwrap_or_default();
            if !name.is_empty() {
                on_delta(StreamDelta::ToolCallPending(name));
            }
            let index = state.tool_calls.len();
            if let Some(item_id) = item.get("id").and_then(Value::as_str) {
                state.tool_index_by_item.insert(item_id.to_string(), index);
            }
            state.tool_calls.push(ToolCall {
                id: item
                    .get("call_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                function: ToolCallFunction {
                    name: name.to_string(),
                    arguments: item
                        .get("arguments")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                },
            });
        }
        "response.function_call_arguments.delta" => {
            let Some(delta) = event.get("delta").and_then(Value::as_str) else {
                return;
            };
            if let Some(call) = stream_tool_call_mut(state, event) {
                call.function.arguments.push_str(delta);
                on_delta(StreamDelta::ToolCallArguments(delta));
            }
        }
        "response.function_call_arguments.done" => {
            // Authoritative arguments for one call — replaces the delta
            // assembly so a dropped fragment can't corrupt the call.
            let Some(arguments) = event.get("arguments").and_then(Value::as_str) else {
                return;
            };
            if let Some(call) = stream_tool_call_mut(state, event) {
                call.function.arguments = arguments.to_string();
            }
        }
        "response.output_item.done" => {
            let Some(item) = event.get("item") else {
                return;
            };
            if item.get("type").and_then(Value::as_str) != Some("reasoning") {
                return;
            }
            if let (Some(id), Some(encrypted)) = (
                item.get("id").and_then(Value::as_str),
                item.get("encrypted_content").and_then(Value::as_str),
            ) {
                state.reasoning_details.push(json!({
                    "type": REASONING_DETAIL_TYPE,
                    "id": id,
                    "model": state.requested_model,
                    "summary": item.get("summary").cloned().unwrap_or_else(|| json!([])),
                    "encrypted_content": encrypted,
                }));
            }
        }
        "response.completed" | "response.incomplete" | "response.failed" => {
            state.terminal = true;
            let Some(response) = event.get("response") else {
                return;
            };
            state.status = response
                .get("status")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| Some(event_type.trim_start_matches("response.").to_string()));
            if event_type == "response.incomplete" {
                state.status = Some("incomplete".into());
            }
            state.incomplete_reason = response
                .get("incomplete_details")
                .and_then(|details| details.get("reason"))
                .and_then(Value::as_str)
                .map(str::to_string);
            if let Some(model_name) = response
                .get("model")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
            {
                state.response_model = model_name.to_string();
            }
            if let Some(usage) = usage_from_value(response.get("usage")) {
                state.usage = Some(usage);
            }
            if event_type == "response.failed" {
                state.error_code = provider_error_code(response).map(str::to_string);
                state.rate_limited = stream_error_is_rate_limit(response);
                state.account_action_required = requires_account_action(response);
                state.retry_after =
                    OpenAiCompatibleAdapter::retry_after_from_error_body(&response.to_string());
                state.error = Some(stream_error_detail(
                    response,
                    "The response failed with no upstream message or code.",
                ));
                return;
            }
            // The terminal payload carries the full final output — adopt it
            // as the source of truth over the delta assembly, keeping the
            // assembled state where the payload is silent.
            if let Some(output) = response.get("output").and_then(Value::as_array) {
                let parsed = parse_output_items(output, &state.requested_model);
                state.refused |= parsed.refused;
                if !parsed.content.is_empty() {
                    state.content = parsed.content;
                }
                if !parsed.tool_calls.is_empty() {
                    state.tool_calls = parsed.tool_calls;
                }
                if !parsed.reasoning_details.is_empty() {
                    state.reasoning_details = parsed.reasoning_details;
                }
            }
        }
        "error" => {
            state.terminal = true;
            state.error_code = provider_error_code(event).map(str::to_string);
            state.rate_limited = stream_error_is_rate_limit(event);
            state.account_action_required = requires_account_action(event);
            state.retry_after =
                OpenAiCompatibleAdapter::retry_after_from_error_body(&event.to_string());
            state.error = Some(stream_error_detail(
                event,
                "The response stream failed with no upstream message or code.",
            ));
        }
        _ => {}
    }
}

/// Which output item a stream event belongs to: its `item_id`, else its
/// `output_index`.
fn stream_item_key(event: &Value) -> Option<String> {
    event
        .get("item_id")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| output_index_key(event))
}

fn output_index_key(event: &Value) -> Option<String> {
    event
        .get("output_index")
        .and_then(Value::as_u64)
        .map(|index| format!("#{index}"))
}

/// Route one fragment of message text: a commentary item's text goes to the
/// Thinking display, any other item's to the answer. A fragment from a new
/// item opens a new paragraph instead of gluing onto the last one.
fn forward_message_text(
    state: &mut ResponsesStreamState,
    key: Option<String>,
    text: &str,
    on_delta: &mut (dyn for<'a> FnMut(StreamDelta<'a>) + Send),
) {
    let new_item = key.is_some() && key != state.text_item;
    let commentary = key
        .as_ref()
        .is_some_and(|key| state.commentary_items.contains(key));
    if key.is_some() {
        state.text_item = key;
    }
    if commentary {
        if new_item && state.streamed_reasoning {
            on_delta(StreamDelta::Reasoning(MESSAGE_ITEM_SEPARATOR));
        }
        state.streamed_reasoning = true;
        on_delta(StreamDelta::Reasoning(text));
        return;
    }
    if new_item && !state.content.is_empty() {
        state.content.push_str(MESSAGE_ITEM_SEPARATOR);
        on_delta(StreamDelta::Answer(MESSAGE_ITEM_SEPARATOR));
    }
    state.streamed_answer = true;
    state.content.push_str(text);
    on_delta(StreamDelta::Answer(text));
}

fn stream_error_is_rate_limit(event: &Value) -> bool {
    let error = event.get("error").unwrap_or(event);
    // Classify explicit provider codes, never rate-limit words quoted in an
    // unrelated failure message. Quota and oversized inputs remain terminal
    // or eligible for the existing history repair, not a timed replay.
    matches!(
        provider_error_code(event),
        Some("rate_limit_exceeded" | "rate_limit_error" | "slow_down")
    ) && !requires_account_action(event)
        && !super::is_oversized_request_error(&error.to_string())
}

/// Responses error events normally carry top-level code/message; a failed
/// response carries error.code/message. Accept either envelope without
/// retaining the full event, which may include unrelated response content.
fn stream_error_detail(event: &Value, fallback: &str) -> String {
    let field = |name| {
        event
            .get("error")
            .and_then(|error| error.get(name))
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .or_else(|| {
                event
                    .get(name)
                    .and_then(Value::as_str)
                    .filter(|value| !value.trim().is_empty())
            })
    };
    match (field("code"), field("message")) {
        (Some(code), Some(message)) => format!("{code}: {message}"),
        (Some(code), None) => format!("{code}: no upstream error message was provided."),
        (None, Some(message)) => message.to_string(),
        (None, None) => fallback.to_string(),
    }
}

fn stream_tool_call_mut<'a>(
    state: &'a mut ResponsesStreamState,
    event: &Value,
) -> Option<&'a mut ToolCall> {
    let index = event
        .get("item_id")
        .and_then(Value::as_str)
        .and_then(|id| state.tool_index_by_item.get(id).copied())
        .unwrap_or_else(|| state.tool_calls.len().saturating_sub(1));
    state.tool_calls.get_mut(index)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::traits::Message;

    #[test]
    fn the_catalog_decides_which_models_use_the_responses_surface() {
        assert!(model_uses_responses_surface("gpt-5.6-terra"));
        assert!(model_uses_responses_surface("gpt-5.6-sol"));
        assert!(model_uses_responses_surface("gpt-5.6-luna"));
        assert!(model_uses_responses_surface("gpt-6-astra"));
        assert!(model_uses_responses_surface("gpt-6-sol"));
        assert!(model_uses_responses_surface("gpt-6.2-astra"));
        assert!(!model_uses_responses_surface("gpt-6-unlisted"));
        assert!(model_uses_responses_surface("gpt-5.5"));
        assert!(model_uses_responses_surface("gpt-5.4"));
        assert!(model_uses_responses_surface("gpt-5.4-mini"));
        assert!(!model_uses_responses_surface("gpt-4o"));
        assert!(!model_uses_responses_surface("o4-mini"));
    }

    #[test]
    fn tools_preserve_optional_fields_and_open_request_objects() {
        let parameters = json!({
            "type": "object",
            "properties": {
                "target": { "type": "string" },
                "documentation": crate::agent::web_access::DocumentationRequest::schema(),
                "request": { "anyOf": [{ "type": "string" }, { "type": "object" }] }
            },
            "required": ["target"]
        });
        let definitions = [ToolDefinition {
            name: "inspect".into(),
            description: "Inspect a local file or URL".into(),
            parameters: parameters.clone(),
        }];
        // Both request paths must opt out: implicit strict normalization can
        // force URL-only documentation onto local spreadsheet reads and strip
        // the free-form fields used for spreadsheet queries and operations.
        for stream in [false, true] {
            let body = build_responses_body(
                "gpt-5.6-luna",
                &[Message::user("Read the workbook")],
                Some(&definitions),
                stream,
                None,
            );
            assert_eq!(body["tools"][0]["strict"], json!(false));
            assert_eq!(body["tools"][0]["parameters"], parameters);
        }
    }

    #[test]
    fn history_becomes_typed_input_items_with_reasoning_replayed_first() {
        let assistant = Message::assistant_with_tool_calls(
            "",
            vec![ToolCall {
                id: "call_9".into(),
                function: ToolCallFunction {
                    name: "apply_ops".into(),
                    arguments: "{\"ops\":[1]}".into(),
                },
            }],
        )
        .with_reasoning_details(vec![json!({
            "type": REASONING_DETAIL_TYPE,
            "id": "rs_1",
            "summary": [],
            "encrypted_content": "enc_abc",
        })]);
        let messages = vec![
            Message::system("Be terse."),
            Message::user("Add a sheet"),
            assistant,
            Message::tool_result("call_9", "ok"),
        ];

        let body = build_responses_body(
            "gpt-5.6-terra",
            &messages,
            Some(&[ToolDefinition {
                name: "apply_ops".into(),
                description: "Apply ops".into(),
                parameters: json!({ "type": "object", "properties": {} }),
            }]),
            false,
            None,
        );

        assert_eq!(body["store"], json!(false));
        assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
        assert_eq!(
            body["reasoning"],
            json!({ "effort": "medium", "summary": "auto" })
        );
        assert_eq!(body["max_output_tokens"], json!(32_768));
        assert_eq!(
            body["tools"],
            json!([{
                "type": "function",
                "name": "apply_ops",
                "description": "Apply ops",
                "parameters": { "type": "object", "properties": {} },
                "strict": false,
            }])
        );
        let input = body["input"].as_array().expect("input array");
        assert_eq!(
            input[0],
            json!({ "role": "developer", "content": "Be terse." })
        );
        assert_eq!(
            input[1],
            json!({ "role": "user", "content": "Add a sheet" })
        );
        assert_eq!(
            input[2],
            json!({
                "type": "reasoning",
                "id": "rs_1",
                "summary": [],
                "encrypted_content": "enc_abc",
            })
        );
        // Empty assistant content emits no message item — straight to the call.
        assert_eq!(
            input[3],
            json!({
                "type": "function_call",
                "call_id": "call_9",
                "name": "apply_ops",
                "arguments": "{\"ops\":[1]}",
            })
        );
        assert_eq!(
            input[4],
            json!({
                "type": "function_call_output",
                "call_id": "call_9",
                "output": "ok",
            })
        );
        assert_eq!(input.len(), 5);
    }

    #[test]
    fn user_images_become_input_image_parts() {
        let messages = vec![
            Message::user("Look at this").with_images(vec![ImageContent {
                media_type: "image/png".into(),
                data: "AAA".into(),
            }]),
        ];
        let body = build_responses_body("gpt-5.6-terra", &messages, None, false, None);
        assert_eq!(
            body["input"][0]["content"],
            json!([
                { "type": "input_text", "text": "Look at this" },
                { "type": "input_image", "image_url": "data:image/png;base64,AAA" },
            ])
        );
    }

    #[test]
    fn model_tagged_details_only_replay_to_the_producing_model() {
        let assistant = Message::assistant("Done.").with_reasoning_details(vec![json!({
            "type": REASONING_DETAIL_TYPE,
            "id": "rs_sol",
            "model": "gpt-5.6-sol",
            "summary": [],
            "encrypted_content": "enc_sol",
        })]);
        // Replayed to the same model: the reasoning item survives.
        let same = build_responses_body(
            "gpt-5.6-sol",
            std::slice::from_ref(&assistant),
            None,
            false,
            None,
        );
        assert_eq!(same["input"].as_array().expect("input array").len(), 2);
        // Mid-session switch to a different model: silently skipped —
        // another model's encrypted content would 400 with no repair path.
        let switched = build_responses_body("gpt-5.6-terra", &[assistant], None, false, None);
        let input = switched["input"].as_array().expect("input array");
        assert_eq!(input.len(), 1);
        assert_eq!(input[0]["role"], json!("assistant"));
    }

    #[test]
    fn foreign_reasoning_details_are_not_replayed() {
        let assistant = Message::assistant("Done.").with_reasoning_details(vec![json!({
            "type": "some_other_provider_state",
            "id": "x",
            "encrypted_content": "y",
        })]);
        let body = build_responses_body("gpt-5.6-terra", &[assistant], None, false, None);
        let input = body["input"].as_array().expect("input array");
        assert_eq!(input.len(), 1);
        assert_eq!(input[0]["role"], json!("assistant"));
    }

    #[test]
    fn summary_rejection_classifier_and_strip() {
        assert!(is_reasoning_summary_rejection(
            "Your organization must be verified to use reasoning summaries."
        ));
        assert!(is_reasoning_summary_rejection(
            "reasoning.summary is not supported for this model"
        ));
        assert!(!is_reasoning_summary_rejection(
            "Rate limit reached for gpt-5.6-terra"
        ));

        let mut body = json!({ "model": "m", "reasoning": { "summary": "auto" } });
        assert!(has_reasoning_summary(&body));
        strip_reasoning_summary(&mut body);
        assert!(!has_reasoning_summary(&body));
        assert!(body.get("reasoning").is_none());

        let mut with_effort = json!({ "reasoning": { "effort": "high", "summary": "auto" } });
        strip_reasoning_summary(&mut with_effort);
        assert_eq!(with_effort["reasoning"], json!({ "effort": "high" }));
    }

    #[test]
    fn responses_profiles_bound_reasoning_explicitly() {
        for (model, effort) in [
            ("gpt-5.6-sol", Some(ReasoningEffort::High)),
            ("gpt-5.6-terra", Some(ReasoningEffort::Medium)),
            ("gpt-5.6-luna", Some(ReasoningEffort::Low)),
            ("gpt-4o", None),
        ] {
            assert_eq!(
                responses_policy(model, None).reasoning_effort,
                effort,
                "{model}"
            );
        }
        assert_eq!(
            responses_policy("gpt-5.6-terra", None).max_output_tokens,
            32_768
        );
        assert_eq!(responses_policy("gpt-4o", None).max_output_tokens, 16_384);
    }

    #[test]
    fn stream_events_fold_into_deltas_and_final_state() {
        let mut recorded: Vec<String> = Vec::new();
        let mut state = ResponsesStreamState::new("gpt-5.6-terra");
        {
            let mut on_delta = |delta: StreamDelta<'_>| {
                recorded.push(match delta {
                    StreamDelta::Answer(text) => format!("answer:{text}"),
                    StreamDelta::Reasoning(text) => format!("reasoning:{text}"),
                    StreamDelta::ToolCallPending(name) => format!("pending:{name}"),
                    StreamDelta::ToolCallArguments(fragment) => format!("args:{fragment}"),
                    StreamDelta::Progress(content) => format!("progress:{content}"),
                    StreamDelta::ProviderRetry(content) => format!("retry:{content}"),
                });
            };
            let events = [
                json!({ "type": "response.created", "response": { "id": "resp_1" } }),
                json!({ "type": "response.reasoning_summary_part.added", "item_id": "rs_1", "summary_index": 0 }),
                json!({ "type": "response.reasoning_summary_text.delta", "item_id": "rs_1", "delta": "Weighing options." }),
                // A second summary part must arrive as its own paragraph.
                json!({ "type": "response.reasoning_summary_part.added", "item_id": "rs_1", "summary_index": 1 }),
                json!({ "type": "response.reasoning_summary_text.delta", "item_id": "rs_1", "delta": "Applying." }),
                json!({ "type": "response.output_item.done", "item": {
                    "type": "reasoning", "id": "rs_1",
                    "summary": [{ "type": "summary_text", "text": "Weighing options." }],
                    "encrypted_content": "enc_stream",
                }}),
                json!({ "type": "response.output_text.delta", "item_id": "msg_1", "delta": "On it. " }),
                json!({ "type": "response.output_item.added", "item": {
                    "type": "function_call", "id": "fc_1", "call_id": "call_9",
                    "name": "apply_ops", "arguments": "",
                }}),
                json!({ "type": "response.function_call_arguments.delta", "item_id": "fc_1", "delta": "{\"ops\":" }),
                json!({ "type": "response.function_call_arguments.delta", "item_id": "fc_1", "delta": "[]}" }),
                // The terminal payload deliberately DIFFERS from the delta
                // assembly (extra text, different arguments, fresh encrypted
                // content) so this test fails if the source-of-truth
                // adoption is ever dropped.
                json!({ "type": "response.completed", "response": {
                    "id": "resp_1", "status": "completed", "model": "gpt-5.6-terra-2026-06-01",
                    "usage": {
                        "input_tokens": 20, "output_tokens": 8, "total_tokens": 28,
                        "input_tokens_details": { "cached_tokens": 12 },
                    },
                    "output": [
                        { "type": "reasoning", "id": "rs_1",
                          "summary": [{ "type": "summary_text", "text": "Weighing options." }],
                          "encrypted_content": "enc_final" },
                        { "type": "message", "role": "assistant",
                          "content": [{ "type": "output_text", "text": "On it. Done." }] },
                        { "type": "function_call", "id": "fc_1", "call_id": "call_9",
                          "name": "apply_ops", "arguments": "{\"ops\":[1]}" },
                    ],
                }}),
            ];
            for event in &events {
                apply_responses_event(event, &mut state, &mut on_delta);
            }
        }

        assert_eq!(
            recorded,
            vec![
                "progress:OpenAI accepted the request; waiting for the first model output..."
                    .to_string(),
                "reasoning:Weighing options.".to_string(),
                "reasoning:\n\n".to_string(),
                "reasoning:Applying.".to_string(),
                "answer:On it. ".to_string(),
                "pending:apply_ops".to_string(),
                "args:{\"ops\":".to_string(),
                "args:[]}".to_string(),
            ]
        );
        assert!(state.terminal);
        // Everything below comes from the completed payload, not the deltas.
        assert_eq!(state.content, "On it. Done.");
        assert_eq!(state.tool_calls.len(), 1);
        assert_eq!(state.tool_calls[0].id, "call_9");
        assert_eq!(state.tool_calls[0].function.name, "apply_ops");
        assert_eq!(state.tool_calls[0].function.arguments, "{\"ops\":[1]}");
        assert_eq!(state.reasoning_details.len(), 1);
        assert_eq!(
            state.reasoning_details[0]["encrypted_content"],
            json!("enc_final")
        );
        // Details are stamped with the REQUESTED model id, not the dated
        // snapshot the terminal payload reports.
        assert_eq!(state.reasoning_details[0]["model"], json!("gpt-5.6-terra"));
        assert_eq!(state.response_model, "gpt-5.6-terra-2026-06-01");
        assert_eq!(
            state.usage.as_ref().map(|usage| usage.prompt_tokens),
            Some(20)
        );
        assert_eq!(
            state
                .usage
                .as_ref()
                .and_then(|usage| usage.cached_prompt_tokens),
            Some(12)
        );

        let response = finalize_chat_response(
            "OpenAI",
            state.response_model.clone(),
            ParsedOutput {
                refused: state.refused,
                content: state.content.clone(),
                tool_calls: state.tool_calls.clone(),
                reasoning_details: state.reasoning_details.clone(),
            },
            state.usage.clone(),
            state.status.as_deref(),
            state.incomplete_reason.as_deref(),
        )
        .expect("response");
        assert_eq!(response.tool_calls.as_ref().map(Vec::len), Some(1));
        assert_eq!(response.reasoning_details.as_ref().map(Vec::len), Some(1));
    }

    /// A cache figure is reported only when the provider sent one: a
    /// missing `input_tokens_details` is None, never a fabricated zero.
    #[test]
    fn responses_usage_reports_cached_tokens_only_when_given() {
        let plain = json!({ "input_tokens": 20, "output_tokens": 8 });
        assert_eq!(
            usage_from_value(Some(&plain)).and_then(|usage| usage.cached_prompt_tokens),
            None
        );
        let cold = json!({
            "input_tokens": 20, "output_tokens": 8,
            "input_tokens_details": { "cached_tokens": 0 },
        });
        assert_eq!(
            usage_from_value(Some(&cold)).and_then(|usage| usage.cached_prompt_tokens),
            Some(0)
        );
    }

    fn record_stream(events: &[Value], state: &mut ResponsesStreamState) -> Vec<String> {
        let mut recorded = Vec::new();
        let mut on_delta = |delta: StreamDelta<'_>| match delta {
            StreamDelta::Answer(text) => recorded.push(format!("answer:{text}")),
            StreamDelta::Reasoning(text) => recorded.push(format!("reasoning:{text}")),
            _ => {}
        };
        for event in events {
            apply_responses_event(event, state, &mut on_delta);
        }
        recorded
    }

    /// GPT-5.4 and later label a status update `commentary` and the turn's
    /// answer `final_answer`; only the answer is the reply.
    #[test]
    fn a_commentary_message_streams_as_thinking_and_stays_out_of_the_answer() {
        let commentary = json!({ "type": "message", "id": "msg_c", "role": "assistant",
            "phase": "commentary",
            "content": [{ "type": "output_text", "text": "I can't print .env." }] });
        let answer = json!({ "type": "message", "id": "msg_f", "role": "assistant",
            "phase": "final_answer",
            "content": [{ "type": "output_text", "text": "I can't show .env; it may hold secrets." }] });
        let output = [commentary.clone(), answer.clone()];
        assert_eq!(
            parse_output_items(&output, "gpt-5.6-terra").content,
            "I can't show .env; it may hold secrets."
        );

        let mut state = ResponsesStreamState::new("gpt-5.6-terra");
        let recorded = record_stream(
            &[
                json!({ "type": "response.output_item.added", "output_index": 0, "item": commentary }),
                json!({ "type": "response.output_text.delta", "item_id": "msg_c", "output_index": 0, "delta": "I can't print .env." }),
                json!({ "type": "response.output_text.done", "item_id": "msg_c", "output_index": 0, "text": "I can't print .env." }),
                json!({ "type": "response.output_item.added", "output_index": 1, "item": answer }),
                json!({ "type": "response.output_text.delta", "item_id": "msg_f", "output_index": 1, "delta": "I can't show .env; " }),
                json!({ "type": "response.output_text.delta", "item_id": "msg_f", "output_index": 1, "delta": "it may hold secrets." }),
                json!({ "type": "response.output_text.done", "item_id": "msg_f", "output_index": 1, "text": "I can't show .env; it may hold secrets." }),
            ],
            &mut state,
        );
        assert_eq!(
            recorded,
            vec![
                "reasoning:I can't print .env.",
                "answer:I can't show .env; ",
                "answer:it may hold secrets.",
            ]
        );
        assert_eq!(state.content, "I can't show .env; it may hold secrets.");

        // The terminal payload, the source of truth, agrees.
        record_stream(
            &[json!({ "type": "response.completed", "response": {
                "status": "completed", "output": output } })],
            &mut state,
        );
        assert_eq!(state.content, "I can't show .env; it may hold secrets.");
    }

    /// Without phases, separate message items are separate paragraphs.
    #[test]
    fn unphased_message_items_are_joined_by_a_blank_line() {
        let first = json!({ "type": "message", "id": "msg_1", "role": "assistant",
            "content": [{ "type": "output_text", "text": "First." }] });
        let second = json!({ "type": "message", "id": "msg_2", "role": "assistant",
            "content": [{ "type": "output_text", "text": "Second." }] });
        assert_eq!(
            parse_output_items(&[first, second], "gpt-5.6-terra").content,
            "First.\n\nSecond."
        );

        // Item boundaries come from item_id, else output_index.
        for (first_key, second_key) in [
            (json!({ "item_id": "msg_1" }), json!({ "item_id": "msg_2" })),
            (json!({ "output_index": 0 }), json!({ "output_index": 1 })),
        ] {
            let delta = |key: &Value, text: &str| {
                let mut event = json!({ "type": "response.output_text.delta", "delta": text });
                event
                    .as_object_mut()
                    .unwrap()
                    .extend(key.as_object().unwrap().clone());
                event
            };
            let mut state = ResponsesStreamState::new("gpt-5.6-terra");
            let recorded = record_stream(
                &[
                    delta(&first_key, "Fir"),
                    delta(&first_key, "st."),
                    delta(&second_key, "Second."),
                ],
                &mut state,
            );
            assert_eq!(
                recorded,
                vec!["answer:Fir", "answer:st.", "answer:\n\n", "answer:Second."]
            );
            assert_eq!(state.content, "First.\n\nSecond.");
        }
    }

    #[test]
    fn failed_stream_surfaces_the_upstream_error() {
        let mut state = ResponsesStreamState::new("gpt-5.6-terra");
        let mut on_delta = |_: StreamDelta<'_>| {};
        apply_responses_event(
            &json!({ "type": "response.failed", "response": {
                "status": "failed",
                "error": { "code": "server_error", "message": "The model overheated." },
            }}),
            &mut state,
            &mut on_delta,
        );
        assert!(state.terminal);
        assert_eq!(
            state.error.as_deref(),
            Some("server_error: The model overheated.")
        );
    }

    #[test]
    fn stream_error_preserves_top_level_and_nested_codes_and_messages() {
        for (event, expected) in [
            (
                json!({"type":"error","code":"rate_limit_exceeded","message":"Retry after 12 seconds."}),
                "rate_limit_exceeded: Retry after 12 seconds.",
            ),
            (
                json!({"type":"error","error":{"code":"server_error","message":"Upstream generation failed."}}),
                "server_error: Upstream generation failed.",
            ),
            (
                json!({"type":"error","code":"context_length_exceeded"}),
                "context_length_exceeded: no upstream error message was provided.",
            ),
            (
                json!({"type":"error","message":"","error":{"message":"Nested detail retained."}}),
                "Nested detail retained.",
            ),
            (
                json!({"type":"error","request":{"api_key":"must-not-be-dumped"}}),
                "The response stream failed with no upstream message or code.",
            ),
        ] {
            let mut state = ResponsesStreamState::new("gpt-5.6-luna");
            apply_responses_event(&event, &mut state, &mut |_: StreamDelta<'_>| {});
            assert!(state.terminal);
            assert_eq!(state.error.as_deref(), Some(expected));
        }
    }

    #[test]
    fn stream_rate_limit_retry_requires_explicit_code_and_no_model_output() {
        let rejected = json!({"type":"error", "error":{
            "code":"rate_limit_exceeded", "message":"Rate limit reached", "retryDelay":"90s"
        }});
        let mut state = ResponsesStreamState::new("gpt-5.6-luna");
        apply_responses_event(&json!({"type":"response.created"}), &mut state, &mut |_| {});
        apply_responses_event(&rejected, &mut state, &mut |_| {});
        assert!(state.rate_limited);
        assert!(
            !state.has_model_output(),
            "metadata does not consume output"
        );
        assert_eq!(state.retry_after, Some(Duration::from_secs(90)));
        assert!(state.automatic_replay_stop_reason().is_none());
        for absent_code in [Value::Null, json!(""), json!(" ")] {
            let mut state = ResponsesStreamState::new("gpt-5.6-luna");
            apply_responses_event(
                &json!({"type":"error","error":{
                    "code":absent_code,"type":"rate_limit_error","retryDelay":"90s"
                }}),
                &mut state,
                &mut |_| {},
            );
            assert!(state.rate_limited);
            assert_eq!(state.retry_after, Some(Duration::from_secs(90)));
            assert!(state.automatic_replay_stop_reason().is_none());
        }

        for output in [
            json!({"type":"response.output_text.delta", "delta":"Answer"}),
            json!({"type":"response.reasoning_text.delta", "delta":"Reasoning"}),
            json!({"type":"response.output_item.added", "item":{
                "type":"function_call", "id":"item-1", "call_id":"call-1", "name":"inspect"
            }}),
        ] {
            let mut state = ResponsesStreamState::new("gpt-5.6-luna");
            apply_responses_event(&output, &mut state, &mut |_| {});
            apply_responses_event(&rejected, &mut state, &mut |_| {});
            assert!(state.rate_limited);
            assert!(
                state.has_model_output(),
                "consumed output must not replay: {output}"
            );
            assert!(state.automatic_replay_stop_reason().is_some());
        }
        for error in [
            json!({"code":"insufficient_quota", "message":"Rate limit reached"}),
            json!({"code":"invalid_request_error", "message":"rate_limit_exceeded"}),
            json!({"code":"invalid_request_error", "type":"rate_limit_error"}),
            json!({"message":"Rate limit reached"}),
            json!({"code":"rate_limit_exceeded", "message":"tokens per min: Limit 500000, Requested 600000"}),
        ] {
            assert!(!stream_error_is_rate_limit(&json!({"error":error})));
        }
        assert!(stream_error_is_rate_limit(&json!({"error":{
            "code":"rate_limit_exceeded", "message":"tokens per min: Limit 500000, Used 393592, Requested 162279"
        }})));
    }

    #[test]
    fn structured_account_errors_stop_without_rate_wait_or_plain_fallback() {
        for code in [
            "insufficient_quota",
            "credit_balance_exhausted",
            "organization_spend_limit_exceeded",
            "project_spend_limit_exceeded",
            "organization_usage_limit_exceeded",
        ] {
            for event in [
                json!({"type":"error", "code":code, "message":"Account action required"}),
                json!({"type":"response.failed", "response":{"error":{
                    "code":code, "message":"Account action required"
                }}}),
            ] {
                let mut state = ResponsesStreamState::new("gpt-5.6-luna");
                apply_responses_event(&event, &mut state, &mut |_| {});
                assert!(state.terminal);
                assert!(!state.rate_limited);
                let reason = state.automatic_replay_stop_reason().unwrap();
                assert!(reason.contains("did not retry"));
                let error = ProviderRetryStopped::new(
                    "OpenAI",
                    state.error.as_deref().unwrap(),
                    reason,
                    None,
                );
                assert!(error.to_string().contains(code));
            }
        }
        assert!(!requires_account_action(&json!({
            "code":"server_error", "message":"Example insufficient_quota error"
        })));
    }

    /// The Responses stream reaches the same account-action answer as the
    /// HTTP paths for every body in the shared table.
    #[test]
    fn stream_account_action_agrees_with_the_shared_classifier_table() {
        for (body, account_action) in super::super::ACCOUNT_ACTION_BODIES {
            let error = serde_json::from_str::<Value>(body).unwrap()["error"].clone();
            for event in [
                json!({"type":"error", "error":error}),
                json!({"type":"response.failed", "response":{"error":error}}),
            ] {
                let mut state = ResponsesStreamState::new("gpt-5.6-luna");
                apply_responses_event(&event, &mut state, &mut |_| {});
                assert_eq!(state.account_action_required, account_action, "{event}");
                assert!(!(account_action && state.rate_limited), "{event}");
            }
        }
    }

    #[test]
    fn incomplete_stream_with_no_output_reports_the_token_limit() {
        let response = finalize_chat_response(
            "OpenAI",
            "gpt-5.6-terra".into(),
            ParsedOutput::default(),
            None,
            Some("incomplete"),
            Some("max_output_tokens"),
        )
        .expect("termination and usage must survive even an empty output");
        assert!(response.output_limit_reached);
        assert!(response.content.is_empty());
    }
}
