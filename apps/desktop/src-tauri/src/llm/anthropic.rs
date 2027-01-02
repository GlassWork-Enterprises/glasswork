use super::traits::{
    ChatResponse, Message, MessageRole, StreamDelta, ToolCall, ToolCallFunction, ToolDefinition,
    Usage,
};
use crate::model_catalog::ReasoningEffort;
use reqwest::Client;
use serde::{Deserialize, Serialize};

const PROVIDER_NAME: &str = "Anthropic";
const DEFAULT_BASE_URL: &str = "https://api.anthropic.com";
/// Output allowance per turn for a catalogued model: the Responses
/// adapter's figure, never above the model's own published limit.
const MAX_OUTPUT_TOKENS: u32 = 32_768;
/// A model the catalog does not know may be an older one whose limit is
/// this low; asking for more than a model allows is a provider error.
const UNCATALOGUED_MAX_OUTPUT_TOKENS: u32 = 4096;

/// The `max_tokens` to request for `model`. The API requires the field.
fn max_tokens_for(model: &str, effort: Option<ReasoningEffort>) -> u32 {
    crate::model_catalog::model_facts("anthropic", model)
        .and_then(|facts| facts.max_output_tokens)
        .map_or(UNCATALOGUED_MAX_OUTPUT_TOKENS, |limit| {
            limit.min(ReasoningEffort::output_allowance(effort, MAX_OUTPUT_TOKENS))
        })
}
const API_VERSION: &str = "2023-06-01";

/// True when the reply was cut short rather than finished. Claude 4.5 and
/// later accept a request whose input plus `max_tokens` exceeds the context
/// window and stop with `model_context_window_exceeded` when generation
/// reaches it; that reply is as incomplete as one that hit `max_tokens`.
fn output_cut_short(stop_reason: Option<&str>) -> bool {
    matches!(
        stop_reason,
        Some("max_tokens" | "model_context_window_exceeded")
    )
}

fn check_stop_reason(
    reason: Option<&str>,
    content: &str,
    calls: &[ToolCall],
) -> Result<(), super::IncompleteReply> {
    if let Some(reason) = reason {
        if reason == "tool_use"
            && (calls.is_empty()
                || calls
                    .iter()
                    .any(|call| call.id.trim().is_empty() || call.function.name.trim().is_empty()))
        {
            return Err(super::IncompleteReply::new(
                PROVIDER_NAME,
                "tool-use stop without a complete, identifiable call batch",
                content.to_owned(),
            ));
        }
        if !output_cut_short(Some(reason))
            && !matches!(reason, "end_turn" | "tool_use" | "stop_sequence")
        {
            return Err(super::IncompleteReply::new(
                PROVIDER_NAME,
                &format!("stop_reason={}", super::redact::bounded(reason, None, 96)),
                content.to_string(),
            ));
        }
    }
    Ok(())
}

#[derive(Clone)]
pub struct AnthropicAdapter {
    client: Client,
    /// The chosen level for this copy's requests (`LlmManager::with_effort`).
    pub(super) effort: Option<ReasoningEffort>,
}

#[derive(Serialize)]
struct AnthropicRequest {
    model: String,
    max_tokens: u32,
    messages: Vec<AnthropicMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    system: Option<Vec<SystemBlock>>,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<AnthropicTool>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_config: Option<OutputConfig>,
}

#[derive(Serialize)]
struct OutputConfig {
    effort: &'static str,
}

impl From<ReasoningEffort> for OutputConfig {
    fn from(effort: ReasoningEffort) -> Self {
        Self {
            effort: effort.as_str(),
        }
    }
}

/// Marks a content block as a prompt-cache breakpoint (`{"type":"ephemeral"}`).
/// Everything up to and including a marked block is cached and re-billed at ~10%
/// of the input price on subsequent turns instead of full price.
#[derive(Serialize)]
struct CacheControl {
    #[serde(rename = "type")]
    kind: &'static str,
}

impl CacheControl {
    fn ephemeral() -> Self {
        Self { kind: "ephemeral" }
    }
}

/// Whether a request should write prompt-cache entries.
///
/// `Reused` is every turn of an agent run: the tool manifest, the system
/// prompt and the conversation so far are all sent again next turn, so
/// caching them turns full-price input into 0.1× cache reads.
///
/// `OneShot` is a prompt nobody will send again — the compaction
/// summariser, capability probes. A cache write costs 1.25× input for an
/// entry that is never read, so those requests opt out.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CachePolicy {
    Reused,
    OneShot,
}

impl CachePolicy {
    fn caches(self) -> bool {
        matches!(self, Self::Reused)
    }
}

/// A system-prompt content block. Anthropic accepts `system` as a string or as an
/// array of text blocks; the array form is required to attach `cache_control`.
#[derive(Serialize)]
struct SystemBlock {
    #[serde(rename = "type")]
    kind: &'static str,
    text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_control: Option<CacheControl>,
}

impl SystemBlock {
    fn new(text: String, policy: CachePolicy) -> Self {
        Self {
            kind: "text",
            text,
            cache_control: policy.caches().then(CacheControl::ephemeral),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct AnthropicMessage {
    role: String,
    content: AnthropicContent,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum AnthropicContent {
    Text(String),
    Blocks(Vec<AnthropicContentBlock>),
}

/// `cache_control` on a request content block. Never read back off the
/// wire — responses don't echo it — so deserialization skips the field.
type BlockCacheControl = Option<CacheControl>;

#[derive(Serialize, Deserialize)]
#[serde(tag = "type")]
enum AnthropicContentBlock {
    #[serde(rename = "text")]
    Text {
        text: String,
        #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
        cache_control: BlockCacheControl,
    },
    #[serde(rename = "tool_use")]
    ToolUse {
        id: String,
        name: String,
        input: serde_json::Value,
        #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
        cache_control: BlockCacheControl,
    },
    #[serde(rename = "tool_result")]
    ToolResult {
        tool_use_id: String,
        content: ToolResultContent,
        #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
        cache_control: BlockCacheControl,
    },
    #[serde(rename = "image")]
    Image {
        source: AnthropicImageSource,
        #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
        cache_control: BlockCacheControl,
    },
}

impl AnthropicContentBlock {
    /// Attach a cache breakpoint to this block.
    fn cache_here(&mut self) {
        let slot = match self {
            Self::Text { cache_control, .. }
            | Self::ToolUse { cache_control, .. }
            | Self::ToolResult { cache_control, .. }
            | Self::Image { cache_control, .. } => cache_control,
        };
        *slot = Some(CacheControl::ephemeral());
    }
}

/// Tool result content: a plain string (the historical wire format, kept for
/// text-only results) or content blocks when the result carries images.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum ToolResultContent {
    Text(String),
    Blocks(Vec<ToolResultBlock>),
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type")]
enum ToolResultBlock {
    #[serde(rename = "text")]
    Text { text: String },
    #[serde(rename = "image")]
    Image { source: AnthropicImageSource },
}

#[derive(Serialize, Deserialize)]
struct AnthropicImageSource {
    #[serde(rename = "type")]
    kind: String,
    media_type: String,
    data: String,
}

impl AnthropicImageSource {
    fn base64(image: &super::traits::ImageContent) -> Self {
        Self {
            kind: "base64".to_string(),
            media_type: image.media_type.clone(),
            data: image.data.clone(),
        }
    }
}

#[derive(Serialize)]
struct AnthropicTool {
    name: String,
    description: String,
    input_schema: serde_json::Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_control: Option<CacheControl>,
}

#[derive(Deserialize)]
struct AnthropicResponse {
    #[serde(default)]
    stop_reason: Option<String>,
    content: Vec<AnthropicResponseBlock>,
    model: String,
    usage: AnthropicUsage,
}

#[derive(Deserialize)]
#[serde(tag = "type")]
enum AnthropicResponseBlock {
    #[serde(rename = "text")]
    Text { text: String },
    #[serde(rename = "tool_use")]
    ToolUse {
        id: String,
        name: String,
        input: serde_json::Value,
    },
}

#[derive(Deserialize)]
struct AnthropicUsage {
    input_tokens: u32,
    output_tokens: u32,
    cache_read_input_tokens: Option<u32>,
    cache_creation_input_tokens: Option<u32>,
}

/// Anthropic's `input_tokens` is only the uncached input after the last
/// cache breakpoint; the whole prompt adds cache reads and writes.
/// `Usage::prompt_tokens` is the whole prompt, as the other adapters report
/// it, so the context meter and the spend cap see the cached prefix too.
fn usage_from_parts(
    input_tokens: u32,
    cache_read: Option<u32>,
    cache_write: Option<u32>,
    output_tokens: u32,
) -> Usage {
    let prompt_tokens = input_tokens
        .saturating_add(cache_read.unwrap_or(0))
        .saturating_add(cache_write.unwrap_or(0));
    Usage {
        prompt_tokens,
        completion_tokens: output_tokens,
        total_tokens: prompt_tokens.saturating_add(output_tokens),
        cached_prompt_tokens: cache_read,
        cache_write_prompt_tokens: cache_write,
    }
}

#[derive(Deserialize)]
struct AnthropicStreamEvent {
    error: Option<serde_json::Value>,
    #[serde(rename = "type")]
    event_type: String,
    delta: Option<AnthropicStreamDelta>,
    content_block: Option<AnthropicStreamContentBlock>,
    message: Option<AnthropicStreamMessage>,
    usage: Option<AnthropicStreamUsage>,
}

#[derive(Deserialize)]
struct AnthropicStreamDelta {
    stop_reason: Option<String>,
    text: Option<String>,
    partial_json: Option<String>,
}

#[derive(Deserialize)]
struct AnthropicStreamContentBlock {
    #[serde(rename = "type")]
    kind: String,
    id: Option<String>,
    name: Option<String>,
}

#[derive(Deserialize)]
struct AnthropicStreamMessage {
    model: Option<String>,
    usage: Option<AnthropicStreamUsage>,
}

#[derive(Default, Deserialize)]
struct AnthropicStreamUsage {
    input_tokens: Option<u32>,
    output_tokens: Option<u32>,
    cache_read_input_tokens: Option<u32>,
    cache_creation_input_tokens: Option<u32>,
}

impl AnthropicStreamUsage {
    /// `message_start` carries the prompt counts; `message_delta` carries
    /// cumulative counts, which repeat the prompt counts when server tools
    /// grew the input. The latest figure for each field wins.
    fn update(&mut self, later: &Self) {
        self.input_tokens = later.input_tokens.or(self.input_tokens);
        self.output_tokens = later.output_tokens.or(self.output_tokens);
        self.cache_read_input_tokens = later
            .cache_read_input_tokens
            .or(self.cache_read_input_tokens);
        self.cache_creation_input_tokens = later
            .cache_creation_input_tokens
            .or(self.cache_creation_input_tokens);
    }
}

impl AnthropicAdapter {
    pub fn new() -> Self {
        Self {
            client: super::transport_error::chat_client(),
            effort: None,
        }
    }

    fn effort_for(&self, model: &str) -> Option<ReasoningEffort> {
        crate::model_catalog::accepted_effort("anthropic", model, self.effort)
    }

    fn convert_messages(messages: &[Message]) -> (Option<String>, Vec<AnthropicMessage>) {
        let mut system_message = None;
        let mut result = Vec::new();

        for m in messages {
            match m.role {
                MessageRole::System => {
                    if system_message.is_none() {
                        system_message = Some(m.content.clone());
                    } else {
                        // GlassWork owns one primary system prompt at index 0.
                        // Ignore malformed or legacy extras rather than letting
                        // one replace the profile, permission, and repository
                        // instructions Anthropic exposes through its one slot.
                        tracing::warn!(
                            target: "anthropic",
                            "ignoring an extra System message; the primary prompt remains authoritative"
                        );
                    }
                }
                MessageRole::User => {
                    let images = m.images.as_deref().unwrap_or(&[]);
                    let content = if images.is_empty() {
                        AnthropicContent::Text(m.content.clone())
                    } else {
                        let mut blocks: Vec<AnthropicContentBlock> = images
                            .iter()
                            .map(|image| AnthropicContentBlock::Image {
                                source: AnthropicImageSource::base64(image),
                                cache_control: None,
                            })
                            .collect();
                        if !m.content.is_empty() {
                            blocks.push(AnthropicContentBlock::Text {
                                text: m.content.clone(),
                                cache_control: None,
                            });
                        }
                        AnthropicContent::Blocks(blocks)
                    };
                    result.push(AnthropicMessage {
                        role: "user".to_string(),
                        content,
                    });
                }
                MessageRole::Assistant => {
                    if let Some(tool_calls) = &m.tool_calls {
                        let mut blocks = Vec::new();
                        if !m.content.is_empty() {
                            blocks.push(AnthropicContentBlock::Text {
                                text: m.content.clone(),
                                cache_control: None,
                            });
                        }
                        for tc in tool_calls {
                            let input: serde_json::Value =
                                serde_json::from_str(&tc.function.arguments)
                                    .unwrap_or(serde_json::Value::Object(serde_json::Map::new()));
                            blocks.push(AnthropicContentBlock::ToolUse {
                                id: tc.id.clone(),
                                name: tc.function.name.clone(),
                                input,
                                cache_control: None,
                            });
                        }
                        result.push(AnthropicMessage {
                            role: "assistant".to_string(),
                            content: AnthropicContent::Blocks(blocks),
                        });
                    } else {
                        result.push(AnthropicMessage {
                            role: "assistant".to_string(),
                            content: AnthropicContent::Text(m.content.clone()),
                        });
                    }
                }
                MessageRole::Tool => {
                    let tool_call_id = m.tool_call_id.clone().unwrap_or_default();
                    let images = m.images.as_deref().unwrap_or(&[]);
                    let content = if images.is_empty() {
                        ToolResultContent::Text(m.content.clone())
                    } else {
                        let mut blocks = Vec::new();
                        if !m.content.is_empty() {
                            blocks.push(ToolResultBlock::Text {
                                text: m.content.clone(),
                            });
                        }
                        blocks.extend(images.iter().map(|image| ToolResultBlock::Image {
                            source: AnthropicImageSource::base64(image),
                        }));
                        ToolResultContent::Blocks(blocks)
                    };
                    result.push(AnthropicMessage {
                        role: "user".to_string(),
                        content: AnthropicContent::Blocks(vec![
                            AnthropicContentBlock::ToolResult {
                                tool_use_id: tool_call_id,
                                content,
                                cache_control: None,
                            },
                        ]),
                    });
                }
            }
        }

        (system_message, result)
    }

    /// Mark the last two messages as cache breakpoints so a growing
    /// conversation caches incrementally.
    ///
    /// Without this the tool manifest and system prompt are cached but the
    /// history — which on a long run dwarfs both — is re-billed at full
    /// price every turn. Two rolling breakpoints rather than one: when the
    /// last one advances next turn, the previous one is still a valid
    /// prefix and turns into a hit instead of a miss. Anthropic allows 4
    /// per request; the tool manifest and the system prompt take the other
    /// two.
    ///
    /// A `Text` content string cannot carry `cache_control`, so those
    /// messages are promoted to a single-block array first.
    fn mark_history_cache_breakpoints(messages: &mut [AnthropicMessage]) {
        const ROLLING_BREAKPOINTS: usize = 2;

        let start = messages.len().saturating_sub(ROLLING_BREAKPOINTS);
        for message in &mut messages[start..] {
            if let AnthropicContent::Text(text) = &message.content {
                message.content = AnthropicContent::Blocks(vec![AnthropicContentBlock::Text {
                    text: text.clone(),
                    cache_control: None,
                }]);
            }
            if let AnthropicContent::Blocks(blocks) = &mut message.content {
                if let Some(last) = blocks.last_mut() {
                    last.cache_here();
                }
            }
        }
    }

    /// Build the tool manifest, marking the last tool as a breakpoint so the
    /// whole (stable) block is cached and cheaply reused every turn.
    fn build_tools(
        tools: Option<&[ToolDefinition]>,
        policy: CachePolicy,
    ) -> Option<Vec<AnthropicTool>> {
        tools.map(|ts| {
            let last = ts.len().saturating_sub(1);
            ts.iter()
                .enumerate()
                .map(|(i, t)| AnthropicTool {
                    name: t.name.clone(),
                    description: t.description.clone(),
                    input_schema: t.parameters.clone(),
                    cache_control: (policy.caches() && i == last).then(CacheControl::ephemeral),
                })
                .collect()
        })
    }

    pub async fn chat(
        &self,
        model: &str,
        api_key: Option<&str>,
        base_url: Option<&str>,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
    ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
        self.chat_with_cache(
            model,
            api_key,
            base_url,
            messages,
            tools,
            CachePolicy::Reused,
        )
        .await
    }

    pub async fn chat_with_cache(
        &self,
        model: &str,
        api_key: Option<&str>,
        base_url: Option<&str>,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
        policy: CachePolicy,
    ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
        let api_key = api_key.ok_or("API key required for Anthropic")?;
        let base_url = base_url.unwrap_or(DEFAULT_BASE_URL);

        let (system_message, mut anthropic_messages) = Self::convert_messages(&messages);
        if policy.caches() {
            Self::mark_history_cache_breakpoints(&mut anthropic_messages);
        }

        let effort = self.effort_for(model);
        let request = AnthropicRequest {
            max_tokens: max_tokens_for(model, effort),
            model: model.to_string(),
            messages: anthropic_messages,
            system: system_message.map(|s| vec![SystemBlock::new(s, policy)]),
            stream: false,
            tools: Self::build_tools(tools, policy),
            output_config: effort.map(OutputConfig::from),
        };

        let mut attempt = 0;
        let response = loop {
            match self.post(base_url, api_key, &request).await {
                Ok(response) => break response,
                Err(error) => {
                    super::transport_error::wait_before_resend(
                        PROVIDER_NAME,
                        "chat request",
                        error,
                        &mut attempt,
                        Some(api_key),
                        &mut |_| {},
                    )
                    .await?
                }
            }
        };

        if !response.status().is_success() {
            let status = response.status();
            let error_text = response.text().await?;
            return Err(super::openai_compat::provider_http_error(
                PROVIDER_NAME,
                super::openai_compat::RequestSurface::Plain,
                status,
                &error_text,
                Some(api_key),
            ));
        }

        let anthropic_response: AnthropicResponse = response.json().await?;

        let mut content = String::new();
        let mut tool_calls = Vec::new();

        for block in &anthropic_response.content {
            match block {
                AnthropicResponseBlock::Text { text } => {
                    content.push_str(text);
                }
                AnthropicResponseBlock::ToolUse { id, name, input } => {
                    tool_calls.push(ToolCall {
                        id: id.clone(),
                        function: ToolCallFunction {
                            name: name.clone(),
                            arguments: serde_json::to_string(input).unwrap_or_default(),
                        },
                    });
                }
            }
        }

        check_stop_reason(
            anthropic_response.stop_reason.as_deref(),
            &content,
            &tool_calls,
        )?;
        let usage = &anthropic_response.usage;
        Ok(ChatResponse {
            output_limit_reached: output_cut_short(anthropic_response.stop_reason.as_deref()),
            content,
            model: anthropic_response.model,
            usage: Some(usage_from_parts(
                usage.input_tokens,
                usage.cache_read_input_tokens,
                usage.cache_creation_input_tokens,
                usage.output_tokens,
            )),
            tool_calls: if tool_calls.is_empty() {
                None
            } else {
                Some(tool_calls)
            },
            fallback: None,
            reasoning_details: None,
        })
    }

    /// Streaming chat that keeps full tool-call support: kind-tagged deltas
    /// are forwarded to `on_delta` as they arrive; tool_use blocks
    /// accumulate from `input_json_delta` events; the complete response is
    /// returned at the end exactly as [`Self::chat`] would have built it.
    pub async fn chat_streamed(
        &self,
        model: &str,
        api_key: Option<&str>,
        base_url: Option<&str>,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
        on_delta: &mut (dyn for<'a> FnMut(StreamDelta<'a>) + Send),
    ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
        let api_key = api_key.ok_or("API key required for Anthropic")?;
        let base_url = base_url.unwrap_or(DEFAULT_BASE_URL);

        let (system_message, mut anthropic_messages) = Self::convert_messages(&messages);
        Self::mark_history_cache_breakpoints(&mut anthropic_messages);

        let effort = self.effort_for(model);
        let request = AnthropicRequest {
            max_tokens: max_tokens_for(model, effort),
            model: model.to_string(),
            messages: anthropic_messages,
            system: system_message.map(|s| vec![SystemBlock::new(s, CachePolicy::Reused)]),
            stream: true,
            tools: Self::build_tools(tools, CachePolicy::Reused),
            output_config: effort.map(OutputConfig::from),
        };

        let mut attempt = 0;
        let response = loop {
            match self.post(base_url, api_key, &request).await {
                Ok(response) => break response,
                Err(error) => {
                    super::transport_error::wait_before_resend(
                        PROVIDER_NAME,
                        "chat stream request",
                        error,
                        &mut attempt,
                        Some(api_key),
                        on_delta,
                    )
                    .await?
                }
            }
        };

        if !response.status().is_success() {
            let status = response.status();
            let error_text = response.text().await?;
            return Err(super::openai_compat::provider_http_error(
                PROVIDER_NAME,
                super::openai_compat::RequestSurface::Streamed,
                status,
                &error_text,
                Some(api_key),
            ));
        }

        use futures::StreamExt;
        let mut byte_stream = response.bytes_stream();
        let mut lines = super::sse::SseLines::default();
        let mut content = String::new();
        let mut tool_calls: Vec<ToolCall> = Vec::new();
        let mut stop_reason = None;
        let mut message_stopped = false;
        let mut current_tool: Option<usize> = None;
        let mut response_model = model.to_string();
        let mut usage = AnthropicStreamUsage::default();

        'stream: while let Some(chunk_result) = byte_stream.next().await {
            let chunk = chunk_result.map_err(|error| {
                let detail = super::transport_error::describe(
                    PROVIDER_NAME,
                    "chat stream",
                    error,
                    Some(api_key),
                );
                super::IncompleteReply::stream_read_error(PROVIDER_NAME, detail, &mut content)
            })?;
            lines.push(&chunk);
            while let Some(data) = lines.next_data("Anthropic") {
                let data = data.map_err(|detail| {
                    super::IncompleteReply::stream_read_error(PROVIDER_NAME, detail, &mut content)
                })?;
                if data.trim().is_empty() {
                    continue;
                }
                let event = serde_json::from_str::<AnthropicStreamEvent>(&data).map_err(|_| {
                    super::IncompleteReply::new(
                        PROVIDER_NAME,
                        "invalid message stream event",
                        std::mem::take(&mut content),
                    )
                })?;
                match event.event_type.as_str() {
                    "message_start" => {
                        if let Some(message) = &event.message {
                            if let Some(streamed_model) = &message.model {
                                response_model = streamed_model.clone();
                            }
                            if let Some(start_usage) = &message.usage {
                                usage.update(start_usage);
                            }
                        }
                    }
                    "content_block_start" => {
                        current_tool = match &event.content_block {
                            Some(block) if block.kind == "tool_use" => {
                                let name = block.name.clone().unwrap_or_default();
                                if !name.is_empty() {
                                    on_delta(StreamDelta::ToolCallPending(&name));
                                }
                                tool_calls.push(ToolCall {
                                    id: block.id.clone().unwrap_or_default(),
                                    function: ToolCallFunction {
                                        name,
                                        arguments: String::new(),
                                    },
                                });
                                Some(tool_calls.len() - 1)
                            }
                            _ => None,
                        };
                    }
                    "content_block_stop" => {
                        current_tool = None;
                    }
                    "content_block_delta" => {
                        if let Some(delta) = &event.delta {
                            if let Some(text) = &delta.text {
                                content.push_str(text);
                                on_delta(StreamDelta::Answer(text));
                            }
                            if let Some(partial) = &delta.partial_json {
                                if let Some(index) = current_tool {
                                    tool_calls[index].function.arguments.push_str(partial);
                                    on_delta(StreamDelta::ToolCallArguments(partial));
                                }
                            }
                        }
                    }
                    "message_delta" => {
                        if let Some(reason) = event.delta.and_then(|delta| delta.stop_reason) {
                            stop_reason = Some(reason);
                        }
                        if let Some(delta_usage) = &event.usage {
                            usage.update(delta_usage);
                        }
                    }
                    "message_stop" => {
                        message_stopped = true;
                        break 'stream;
                    }
                    "error" => {
                        let reason = event
                            .error
                            .as_ref()
                            .and_then(|err| err.get("type"))
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("provider stream error");
                        return Err(super::IncompleteReply::new(
                            PROVIDER_NAME,
                            &super::redact::bounded(reason, Some(api_key), 96),
                            content,
                        )
                        .into());
                    }
                    _ => {}
                }
            }
        }

        if !message_stopped {
            return Err(super::IncompleteReply::new(
                PROVIDER_NAME,
                "stream ended before message_stop",
                content,
            )
            .into());
        }
        check_stop_reason(stop_reason.as_deref(), &content, &tool_calls)?;
        let output_limit_reached = output_cut_short(stop_reason.as_deref());

        // Anthropic sends no input_json_delta for tools invoked with empty
        // input — normalize to a valid empty object.
        for call in &mut tool_calls {
            if call.function.arguments.trim().is_empty() {
                call.function.arguments = "{}".to_string();
            }
        }

        if content.trim().is_empty() && tool_calls.is_empty() && !output_limit_reached {
            return Err("Anthropic returned no assistant content on the stream.".into());
        }

        Ok(ChatResponse {
            output_limit_reached,
            content,
            model: response_model,
            usage: Some(usage_from_parts(
                usage.input_tokens.unwrap_or(0),
                usage.cache_read_input_tokens,
                usage.cache_creation_input_tokens,
                usage.output_tokens.unwrap_or(0),
            )),
            tool_calls: if tool_calls.is_empty() {
                None
            } else {
                Some(tool_calls)
            },
            fallback: None,
            reasoning_details: None,
        })
    }

    /// One send of `request`. The raw transport result goes back to the
    /// caller's attempt loop, which classifies a failure before describing
    /// it.
    async fn post(
        &self,
        base_url: &str,
        api_key: &str,
        request: &AnthropicRequest,
    ) -> Result<reqwest::Response, reqwest::Error> {
        self.client
            .post(format!("{}/v1/messages", base_url))
            .header("x-api-key", api_key)
            .header("anthropic-version", API_VERSION)
            .header("Content-Type", "application/json")
            .json(request)
            .send()
            .await
    }
}

impl Default for AnthropicAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_that_ran_out_of_context_window_is_cut_short() {
        assert!(output_cut_short(Some("max_tokens")));
        assert!(output_cut_short(Some("model_context_window_exceeded")));
        assert!(!output_cut_short(Some("end_turn")));
        assert!(!output_cut_short(Some("tool_use")));
        assert!(!output_cut_short(None));
    }

    #[test]
    fn max_tokens_follows_the_catalog_and_never_exceeds_a_models_limit() {
        // A catalogued model gets the adapter's allowance, not 4,096.
        assert_eq!(max_tokens_for("claude-sonnet-5-5", None), MAX_OUTPUT_TOKENS);
        assert_eq!(
            max_tokens_for("claude-haiku-4-5-20251001", None),
            MAX_OUTPUT_TOKENS
        );
        // An unknown id may be a model with a low limit.
        assert_eq!(
            max_tokens_for("claude-3-haiku-20240307", None),
            UNCATALOGUED_MAX_OUTPUT_TOKENS
        );
        // Every Anthropic model the picker offers has a published limit,
        // and the request stays inside it.
        let models = crate::model_catalog::models_for_provider("anthropic");
        assert!(!models.is_empty());
        for model in models {
            let limit = crate::model_catalog::model_facts("anthropic", &model.id)
                .and_then(|facts| facts.max_output_tokens)
                .unwrap_or_else(|| panic!("{} has no max_output_tokens", model.id));
            assert!(max_tokens_for(&model.id, None) <= limit, "{}", model.id);
            assert!(
                max_tokens_for(&model.id, None) > UNCATALOGUED_MAX_OUTPUT_TOKENS,
                "{}",
                model.id
            );
        }
    }
    use crate::llm::ImageContent;

    fn png_image() -> ImageContent {
        ImageContent {
            media_type: "image/png".to_string(),
            data: "aGVsbG8=".to_string(),
        }
    }

    fn request_json(messages: Vec<Message>) -> serde_json::Value {
        request_json_with_policy(messages, CachePolicy::Reused)
    }

    fn request_json_with_policy(messages: Vec<Message>, policy: CachePolicy) -> serde_json::Value {
        let (system, mut anthropic_messages) = AnthropicAdapter::convert_messages(&messages);
        if policy.caches() {
            AnthropicAdapter::mark_history_cache_breakpoints(&mut anthropic_messages);
        }
        let request = AnthropicRequest {
            model: "claude-sonnet-4-5-20250929".to_string(),
            max_tokens: 4096,
            messages: anthropic_messages,
            system: system.map(|s| vec![SystemBlock::new(s, policy)]),
            stream: false,
            tools: None,
            output_config: None,
        };
        serde_json::to_value(&request).expect("request should serialize")
    }

    /// R04: Anthropic has one system slot. A compaction summary must ride the
    /// message history, while the primary system prompt keeps that slot.
    #[tokio::test]
    async fn the_system_prompt_survives_a_compaction() {
        struct Summarizer;
        #[async_trait::async_trait]
        impl crate::llm::ChatClient for Summarizer {
            async fn chat(
                &self,
                _target: crate::llm::ModelTarget<'_>,
                _messages: Vec<Message>,
                _tools: Option<&[crate::llm::ToolDefinition]>,
            ) -> Result<crate::llm::ChatResponse, Box<dyn std::error::Error + Send + Sync>>
            {
                Ok(crate::llm::ChatResponse {
                    output_limit_reached: false,
                    content: "tl;dr: the user asked for an echo.".to_string(),
                    model: "summarizer".to_string(),
                    usage: None,
                    tool_calls: None,
                    fallback: None,
                    reasoning_details: None,
                })
            }
        }
        let mut history = vec![Message::system("You are GlassWork. Use tabs.")];
        for turn in 0..4 {
            history.push(Message::user(format!("request {turn}")));
            history.push(Message::assistant(format!("answer {turn}")));
        }
        history.push(Message::user("latest"));
        let compactor = crate::agent::compactor::Compactor::new(
            std::sync::Arc::new(Summarizer),
            "anthropic",
            "claude-sonnet-4-5-20250929",
            None,
            None,
            Some(60_000),
        );
        let result = compactor.compact(&mut history, &mut Vec::new()).await;
        assert!(result.compacted && result.summarized_messages > 0);

        let json = request_json(history);
        assert_eq!(json["system"][0]["text"], "You are GlassWork. Use tabs.");
        let messages = serde_json::to_string(&json["messages"]).unwrap();
        assert!(messages.contains("<compacted_history"));
    }

    #[test]
    fn an_extra_system_message_cannot_replace_the_primary_prompt() {
        let json = request_json(vec![
            Message::system("You are GlassWork. Keep project rules."),
            Message::system("legacy compacted context"),
            Message::user("continue"),
        ]);

        assert_eq!(
            json["system"][0]["text"],
            "You are GlassWork. Keep project rules."
        );
        assert!(!json["messages"]
            .to_string()
            .contains("legacy compacted context"));
    }

    /// The history breakpoints: without them every turn re-bills the whole
    /// conversation at full input price.
    #[test]
    fn the_last_two_messages_carry_rolling_cache_breakpoints() {
        let json = request_json(vec![
            Message::user("first"),
            Message::assistant("second"),
            Message::user("third"),
            Message::assistant("fourth"),
        ]);

        let messages = json["messages"].as_array().expect("messages array");
        assert_eq!(messages.len(), 4);
        // The two oldest stay plain strings — no breakpoint, no rewrite.
        assert!(messages[0]["content"].is_string());
        assert!(messages[1]["content"].is_string());
        // The two newest are promoted to blocks with a breakpoint on the last.
        for index in [2, 3] {
            let blocks = messages[index]["content"]
                .as_array()
                .unwrap_or_else(|| panic!("message {index} should carry content blocks"));
            assert_eq!(
                blocks.last().expect("a block")["cache_control"]["type"],
                "ephemeral"
            );
        }
    }

    #[test]
    fn a_tool_result_message_takes_its_breakpoint_on_the_result_block() {
        let json = request_json(vec![
            Message::user("run it"),
            Message::tool_result("call-1", "rows: 12"),
        ]);

        let blocks = json["messages"][1]["content"]
            .as_array()
            .expect("tool result blocks");
        assert_eq!(blocks[0]["type"], "tool_result");
        assert_eq!(blocks[0]["cache_control"]["type"], "ephemeral");
    }

    /// One-shot prompts (compaction summaries) are never re-sent, so a cache
    /// write would cost 1.25x input for an entry nobody reads.
    #[test]
    fn one_shot_requests_write_no_cache_entries() {
        let json = request_json_with_policy(
            vec![Message::system("summarise"), Message::user("transcript")],
            CachePolicy::OneShot,
        );

        assert!(json["system"][0].get("cache_control").is_none());
        assert!(json["messages"][0]["content"].is_string());
        assert_eq!(
            json.to_string().matches("cache_control").count(),
            0,
            "a one-shot request must not carry any breakpoint"
        );
    }

    #[test]
    fn user_message_with_image_serializes_base64_image_block() {
        let message = Message::user("What is in this image?").with_images(vec![png_image()]);
        let json = request_json(vec![message]);

        let blocks = json["messages"][0]["content"]
            .as_array()
            .expect("user content should be blocks");
        assert_eq!(blocks[0]["type"], "image");
        assert_eq!(blocks[0]["source"]["type"], "base64");
        assert_eq!(blocks[0]["source"]["media_type"], "image/png");
        assert_eq!(blocks[0]["source"]["data"], "aGVsbG8=");
        assert_eq!(blocks[1]["type"], "text");
        assert_eq!(blocks[1]["text"], "What is in this image?");
    }

    #[test]
    fn tool_message_with_image_serializes_text_and_image_entries() {
        let message =
            Message::tool_result("call-1", "chart rendered").with_images(vec![png_image()]);
        let json = request_json(vec![message]);

        let block = &json["messages"][0]["content"][0];
        assert_eq!(block["type"], "tool_result");
        assert_eq!(block["tool_use_id"], "call-1");
        let entries = block["content"]
            .as_array()
            .expect("tool_result content should be an array");
        assert_eq!(entries[0]["type"], "text");
        assert_eq!(entries[0]["text"], "chart rendered");
        assert_eq!(entries[1]["type"], "image");
        assert_eq!(entries[1]["source"]["type"], "base64");
    }

    #[test]
    fn tool_message_without_images_keeps_string_content() {
        let json = request_json(vec![Message::tool_result("call-1", "plain output")]);

        let block = &json["messages"][0]["content"][0];
        assert_eq!(block["type"], "tool_result");
        assert_eq!(block["content"], "plain output");
    }

    #[test]
    fn message_json_without_images_field_deserializes() {
        let raw = r#"{"role":"user","content":"hello"}"#;
        let message: Message = serde_json::from_str(raw).expect("old message should parse");
        assert!(message.images.is_none());
    }

    /// A canned Anthropic SSE body: one `event:`/`data:` pair per event.
    fn complete_sse(events: &[(&str, &str)]) -> Vec<u8> {
        let mut body: String = events
            .iter()
            .map(|(name, data)| format!("event: {name}\ndata: {data}\n\n"))
            .collect();
        body.push_str("event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n");
        crate::llm::test_http::response(
            "200 OK",
            &[("Content-Type", "text/event-stream")],
            body.as_bytes(),
        )
    }

    /// Every `input_json_delta` fragment is forwarded, so the loop's stall
    /// clock sees a long tool call being written.
    #[tokio::test]
    async fn tool_argument_fragments_are_forwarded_as_they_stream() {
        let (address, _requests) = crate::llm::test_http::serve(vec![complete_sse(&[
            (
                "message_start",
                r#"{"type":"message_start","message":{"model":"claude-sonnet-4-6","usage":{"input_tokens":4}}}"#,
            ),
            (
                "content_block_start",
                r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_1","name":"text_edit","input":{}}}"#,
            ),
            (
                "content_block_delta",
                r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"path\":"}}"#,
            ),
            (
                "content_block_delta",
                r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"\"a.rs\"}"}}"#,
            ),
            (
                "content_block_stop",
                r#"{"type":"content_block_stop","index":0}"#,
            ),
        ])]);
        let mut seen = Vec::new();
        let response = AnthropicAdapter::new()
            .chat_streamed(
                "claude-sonnet-4-6",
                Some("test-key"),
                Some(&format!("http://{address}")),
                vec![Message::user("hi")],
                None,
                &mut |delta| match delta {
                    StreamDelta::ToolCallPending(name) => seen.push(format!("pending:{name}")),
                    StreamDelta::ToolCallArguments(part) => seen.push(format!("args:{part}")),
                    _ => {}
                },
            )
            .await
            .expect("tool call response");
        assert_eq!(
            seen,
            vec!["pending:text_edit", r#"args:{"path":"#, r#"args:"a.rs"}"#]
        );
        let calls = response.tool_calls.expect("one tool call");
        assert_eq!(calls[0].function.arguments, r#"{"path":"a.rs"}"#);
    }

    /// `input_tokens` is only the uncached remainder: the prompt adds cache
    /// reads and writes, which pass through as given. A reply without cache
    /// figures reports none, never zero.
    #[tokio::test]
    async fn usage_counts_the_cached_prefix_in_the_prompt() {
        let reply = |usage: &str| {
            let body = format!(
                r#"{{"model":"claude-sonnet-4-6","content":[{{"type":"text","text":"Hi."}}],"usage":{usage}}}"#
            );
            crate::llm::test_http::response(
                "200 OK",
                &[("Content-Type", "application/json")],
                body.as_bytes(),
            )
        };
        let (address, _requests) = crate::llm::test_http::serve(vec![
            reply(
                r#"{"input_tokens":4,"cache_read_input_tokens":900,"cache_creation_input_tokens":96,"output_tokens":7}"#,
            ),
            reply(r#"{"input_tokens":4,"output_tokens":7}"#),
        ]);
        let adapter = AnthropicAdapter::new();
        let base_url = format!("http://{address}");
        let mut usages = Vec::new();
        for _ in 0..2 {
            let response = adapter
                .chat(
                    "claude-sonnet-4-6",
                    Some("test-key"),
                    Some(&base_url),
                    vec![Message::user("hi")],
                    None,
                )
                .await
                .expect("chat response");
            usages.push(response.usage.expect("usage"));
        }
        let cached = &usages[0];
        assert_eq!(
            (
                cached.prompt_tokens,
                cached.completion_tokens,
                cached.total_tokens
            ),
            (1_000, 7, 1_007)
        );
        assert_eq!(cached.cached_prompt_tokens, Some(900));
        assert_eq!(cached.cache_write_prompt_tokens, Some(96));
        let plain = &usages[1];
        assert_eq!(plain.prompt_tokens, 4);
        assert_eq!(plain.cached_prompt_tokens, None);
        assert_eq!(plain.cache_write_prompt_tokens, None);
    }

    /// The stream takes the prompt counts from `message_start`; a
    /// cumulative `message_delta` that repeats one replaces it, and the
    /// counts it leaves out are kept.
    #[tokio::test]
    async fn streamed_usage_counts_the_cached_prefix_and_keeps_the_latest_totals() {
        let (address, _requests) = crate::llm::test_http::serve(vec![complete_sse(&[
            (
                "message_start",
                r#"{"type":"message_start","message":{"model":"claude-sonnet-4-6","usage":{"input_tokens":4,"cache_read_input_tokens":900,"cache_creation_input_tokens":96,"output_tokens":1}}}"#,
            ),
            (
                "content_block_delta",
                r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hi."}}"#,
            ),
            (
                "message_delta",
                r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"input_tokens":10,"output_tokens":7}}"#,
            ),
        ])]);
        let response = AnthropicAdapter::new()
            .chat_streamed(
                "claude-sonnet-4-6",
                Some("test-key"),
                Some(&format!("http://{address}")),
                vec![Message::user("hi")],
                None,
                &mut |_| {},
            )
            .await
            .expect("streamed response");
        let usage = response.usage.expect("usage");
        assert_eq!(
            (
                usage.prompt_tokens,
                usage.completion_tokens,
                usage.total_tokens
            ),
            (1_006, 7, 1_013)
        );
        assert_eq!(usage.cached_prompt_tokens, Some(900));
        assert_eq!(usage.cache_write_prompt_tokens, Some(96));
    }

    /// 3D-1: Anthropic had no retry at all. A refused connect is now
    /// announced and resent after the shared backoff, within the same
    /// four-send budget as the other adapters.
    #[tokio::test]
    async fn a_refused_connect_is_announced_and_resent_after_the_backoff() {
        let address = crate::llm::test_http::refused_address();
        let reply = complete_sse(&[
            (
                "message_start",
                r#"{"type":"message_start","message":{"model":"claude-sonnet-4-6","usage":{"input_tokens":4}}}"#,
            ),
            (
                "content_block_delta",
                r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Recovered."}}"#,
            ),
        ]);
        let mut notices = Vec::new();
        let mut served = None;
        let response = AnthropicAdapter::new()
            .chat_streamed(
                "claude-sonnet-4-6",
                Some("test-key"),
                Some(&format!("http://{address}")),
                vec![Message::user("hi")],
                None,
                &mut |delta| {
                    if let StreamDelta::ProviderRetry(text) = delta {
                        notices.push(text.to_string());
                        let listener = std::net::TcpListener::bind(address)
                            .expect("the refused port can be bound now");
                        served = Some(crate::llm::test_http::serve_on(
                            listener,
                            vec![reply.clone()],
                        ));
                    }
                },
            )
            .await
            .expect("the resend reaches the provider");
        assert_eq!(response.content, "Recovered.");
        assert_eq!(
            notices,
            vec!["Anthropic could not be reached — waiting 1.000 seconds before retry 2/4. Stop remains available."]
        );
        served
            .expect("the port came up")
            .recv()
            .expect("the resent request arrived");
    }
}
