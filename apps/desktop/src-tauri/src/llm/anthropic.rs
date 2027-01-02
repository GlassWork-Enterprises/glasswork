use super::traits::{
    ChatResponse, Message, MessageRole, StreamDelta, ToolCall, ToolCallFunction, ToolDefinition,
    Usage,
};
use crate::model_catalog::ReasoningEffort;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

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
/// Tag on `Message::reasoning_details` entries this adapter owns.
const THINKING_DETAIL_TYPE: &str = "anthropic_thinking";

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
    #[serde(rename = "thinking")]
    Thinking { thinking: String, signature: String },
    #[serde(rename = "redacted_thinking")]
    RedactedThinking { data: String },
}

impl AnthropicContentBlock {
    /// Attach a cache breakpoint to this block. Thinking blocks cannot carry
    /// one, and never end a message.
    fn cache_here(&mut self) {
        let slot = match self {
            Self::Text { cache_control, .. }
            | Self::ToolUse { cache_control, .. }
            | Self::ToolResult { cache_control, .. }
            | Self::Image { cache_control, .. } => cache_control,
            Self::Thinking { .. } | Self::RedactedThinking { .. } => return,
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
    #[serde(rename = "thinking")]
    Thinking {
        #[serde(default)]
        thinking: String,
        #[serde(default)]
        signature: String,
    },
    #[serde(rename = "redacted_thinking")]
    RedactedThinking { data: String },
    /// A block type this build does not know. The rest of the reply stands.
    #[serde(other)]
    Unknown,
}

/// The thinking blocks of one reply, kept so the next request of the run can
/// send them back.
#[derive(Default)]
struct ReplyThinking {
    blocks: Vec<AnthropicContentBlock>,
    /// A block followed text or a tool call. History keeps no such position,
    /// and the API rejects reordered blocks.
    misplaced: bool,
}

impl ReplyThinking {
    fn push(&mut self, block: AnthropicContentBlock, after_output: bool) {
        self.misplaced |= after_output;
        self.blocks.push(block);
    }

    /// The history entry for these blocks: all of them or none, because the
    /// API rejects part of a run. `prefix` identifies the request that
    /// produced them (see [`AnthropicAdapter::replay_thinking`]).
    fn into_details(self, model: &str, prefix: &str) -> Option<Vec<serde_json::Value>> {
        let unsigned = self.blocks.iter().any(|block| {
            matches!(block, AnthropicContentBlock::Thinking { signature, .. } if signature.is_empty())
        });
        if self.blocks.is_empty() || self.misplaced || unsigned {
            return None;
        }
        Some(vec![json!({
            "type": THINKING_DETAIL_TYPE,
            "model": model,
            "prefix": prefix,
            "blocks": self.blocks,
        })])
    }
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

/// One stream event, or `None` for a type this adapter does not read: a
/// keep-alive `ping`, or a type the API added later.
fn parse_stream_event(data: &str) -> Result<Option<AnthropicStreamEvent>, serde_json::Error> {
    let event: serde_json::Value = serde_json::from_str(data)?;
    let read = event["type"].as_str().is_none_or(|kind| {
        matches!(
            kind,
            "message_start"
                | "content_block_start"
                | "content_block_delta"
                | "content_block_stop"
                | "message_delta"
                | "message_stop"
                | "error"
        )
    });
    read.then(|| serde_json::from_value(event)).transpose()
}

/// The content block the stream is writing.
enum StreamBlock {
    Text,
    /// Index into the reply's tool calls.
    Tool(usize),
    Thinking,
    /// A block type this build does not know: its deltas are not answer text.
    Unknown,
}

#[derive(Deserialize)]
struct AnthropicStreamDelta {
    stop_reason: Option<String>,
    text: Option<String>,
    partial_json: Option<String>,
    thinking: Option<String>,
    signature: Option<String>,
}

#[derive(Deserialize)]
struct AnthropicStreamContentBlock {
    #[serde(rename = "type")]
    kind: String,
    id: Option<String>,
    name: Option<String>,
    /// A string on `redacted_thinking`; other block types may differ.
    data: Option<serde_json::Value>,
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

    /// Put the thinking blocks of earlier replies back in front of the text
    /// and tool calls they led to, and return the fingerprint of this
    /// request, which [`ReplyThinking::into_details`] stores with the reply.
    ///
    /// The API ties a block to the model, system prompt, tools and messages
    /// that produced it, and newer models reject the request when any of them
    /// changed. GlassWork does change them: it clears old tool results,
    /// compacts, and rebuilds the system prompt for each run. So a block goes
    /// back only when everything before it is what its reply was given, and a
    /// block that no longer matches drops the ones before it too: the API
    /// accepts a run of blocks without its oldest, not with a gap.
    fn replay_thinking(
        model: &str,
        system: Option<&str>,
        tools: Option<&[ToolDefinition]>,
        messages: &[Message],
        sent: &mut [AnthropicMessage],
    ) -> String {
        let mut prefix = Sha256::new();
        prefix.update(json!([system, tools]).to_string());
        let mut replay: Vec<(usize, Vec<AnthropicContentBlock>)> = Vec::new();
        // `convert_messages` sends one message for each one that is not System.
        let sources = messages
            .iter()
            .filter(|message| !matches!(message.role, MessageRole::System));
        for (index, (source, message)) in sources.zip(sent.iter()).enumerate() {
            let detail = source
                .reasoning_details
                .iter()
                .flatten()
                .find(|detail| detail["type"] == THINKING_DETAIL_TYPE);
            if let Some(detail) = detail {
                let current = format!("{:x}", prefix.clone().finalize());
                match serde_json::from_value(detail["blocks"].clone()) {
                    Ok(blocks) if detail["model"] == model && detail["prefix"] == current => {
                        replay.push((index, blocks));
                    }
                    _ => replay.clear(),
                }
            }
            prefix.update(json!(message).to_string());
        }
        for (index, mut blocks) in replay {
            let content = &mut sent[index].content;
            match content {
                AnthropicContent::Text(text) => blocks.push(AnthropicContentBlock::Text {
                    text: std::mem::take(text),
                    cache_control: None,
                }),
                AnthropicContent::Blocks(rest) => blocks.append(rest),
            }
            *content = AnthropicContent::Blocks(blocks);
        }
        format!("{:x}", prefix.finalize())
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
        let prefix = Self::replay_thinking(
            model,
            system_message.as_deref(),
            tools,
            &messages,
            &mut anthropic_messages,
        );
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
        let mut reply_thinking = ReplyThinking::default();

        for block in anthropic_response.content {
            let after_output = !content.is_empty() || !tool_calls.is_empty();
            match block {
                AnthropicResponseBlock::Text { text } => {
                    content.push_str(&text);
                }
                AnthropicResponseBlock::ToolUse { id, name, input } => {
                    tool_calls.push(ToolCall {
                        id,
                        function: ToolCallFunction {
                            name,
                            arguments: serde_json::to_string(&input).unwrap_or_default(),
                        },
                    });
                }
                AnthropicResponseBlock::Thinking {
                    thinking,
                    signature,
                } => reply_thinking.push(
                    AnthropicContentBlock::Thinking {
                        thinking,
                        signature,
                    },
                    after_output,
                ),
                AnthropicResponseBlock::RedactedThinking { data } => reply_thinking.push(
                    AnthropicContentBlock::RedactedThinking { data },
                    after_output,
                ),
                AnthropicResponseBlock::Unknown => {}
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
            reasoning_details: reply_thinking.into_details(model, &prefix),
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
        let prefix = Self::replay_thinking(
            model,
            system_message.as_deref(),
            tools,
            &messages,
            &mut anthropic_messages,
        );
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
        let mut current_block = StreamBlock::Text;
        let mut reply_thinking = ReplyThinking::default();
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
                let event = parse_stream_event(&data).map_err(|_| {
                    super::IncompleteReply::new(
                        PROVIDER_NAME,
                        "invalid message stream event",
                        std::mem::take(&mut content),
                    )
                })?;
                let Some(event) = event else {
                    continue;
                };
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
                        current_block = match &event.content_block {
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
                                StreamBlock::Tool(tool_calls.len() - 1)
                            }
                            Some(block)
                                if matches!(
                                    block.kind.as_str(),
                                    "thinking" | "redacted_thinking"
                                ) =>
                            {
                                let opened = if block.kind == "thinking" {
                                    AnthropicContentBlock::Thinking {
                                        thinking: String::new(),
                                        signature: String::new(),
                                    }
                                } else {
                                    let data = block.data.as_ref().and_then(|data| data.as_str());
                                    AnthropicContentBlock::RedactedThinking {
                                        data: data.unwrap_or_default().to_owned(),
                                    }
                                };
                                let after_output = !content.is_empty() || !tool_calls.is_empty();
                                reply_thinking.push(opened, after_output);
                                on_delta(StreamDelta::Reasoning(""));
                                StreamBlock::Thinking
                            }
                            Some(block) if block.kind != "text" => StreamBlock::Unknown,
                            _ => StreamBlock::Text,
                        };
                    }
                    "content_block_stop" => {
                        current_block = StreamBlock::Text;
                    }
                    "content_block_delta" => {
                        let Some(delta) = &event.delta else {
                            continue;
                        };
                        match current_block {
                            StreamBlock::Text => {
                                if let Some(text) = &delta.text {
                                    content.push_str(text);
                                    on_delta(StreamDelta::Answer(text));
                                }
                            }
                            StreamBlock::Tool(index) => {
                                if let Some(partial) = &delta.partial_json {
                                    tool_calls[index].function.arguments.push_str(partial);
                                    on_delta(StreamDelta::ToolCallArguments(partial));
                                }
                            }
                            StreamBlock::Thinking => {
                                let text = delta.thinking.as_deref().unwrap_or_default();
                                if let Some(AnthropicContentBlock::Thinking {
                                    thinking,
                                    signature,
                                }) = reply_thinking.blocks.last_mut()
                                {
                                    thinking.push_str(text);
                                    signature
                                        .push_str(delta.signature.as_deref().unwrap_or_default());
                                }
                                // Often empty: the API then only shows that
                                // the model is still thinking.
                                on_delta(StreamDelta::Reasoning(text));
                            }
                            StreamBlock::Unknown => {}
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
            if !reply_thinking.blocks.is_empty() {
                return Err(super::IncompleteReply::new(
                    PROVIDER_NAME,
                    "the model stopped after thinking, without an answer",
                    content,
                )
                .into());
            }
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
            reasoning_details: reply_thinking.into_details(model, &prefix),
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

    fn json_reply(body: serde_json::Value) -> Vec<u8> {
        crate::llm::test_http::response(
            "200 OK",
            &[("Content-Type", "application/json")],
            body.to_string().as_bytes(),
        )
    }

    async fn plain_chat(base_url: &str, messages: Vec<Message>) -> ChatResponse {
        AnthropicAdapter::new()
            .chat(
                "claude-opus-5",
                Some("test-key"),
                Some(base_url),
                messages,
                None,
            )
            .await
            .expect("the reply is readable")
    }

    /// A model that thinks by default opens its reply with thinking, whose
    /// text is empty unless asked for. That used to fail the whole reply.
    #[tokio::test]
    async fn a_reply_may_open_with_thinking_or_hold_an_unknown_block() {
        let (address, _requests) = crate::llm::test_http::serve(vec![json_reply(json!({
            "model": "claude-opus-5",
            "stop_reason": "end_turn",
            "content": [
                {"type": "thinking", "thinking": "", "signature": "EqMB"},
                {"type": "redacted_thinking", "data": "ZW5j"},
                {"type": "a_later_block", "text": "not the answer", "items": [1]},
                {"type": "text", "text": "Hi."},
            ],
            "usage": {"input_tokens": 4, "output_tokens": 7},
        }))]);
        let response = plain_chat(&format!("http://{address}"), vec![Message::user("hi")]).await;
        assert_eq!(response.complete_text(), Some("Hi."));
        let details = response.reasoning_details.expect("thinking is kept");
        assert_eq!(
            details[0]["blocks"],
            json!([
                {"type": "thinking", "thinking": "", "signature": "EqMB"},
                {"type": "redacted_thinking", "data": "ZW5j"},
            ])
        );
    }

    /// Thinking events reach the loop, empty ones too, so its stall clock
    /// sees a model that thinks for minutes. A ping, an event type and a
    /// block type this build does not know change nothing.
    #[tokio::test]
    async fn a_stream_reports_thinking_and_ignores_what_it_does_not_know() {
        let (address, _requests) = crate::llm::test_http::serve(vec![complete_sse(&[
            (
                "message_start",
                r#"{"type":"message_start","message":{"model":"claude-opus-5","usage":{"input_tokens":4}}}"#,
            ),
            (
                "content_block_start",
                r#"{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}"#,
            ),
            ("ping", r#"{"type":"ping"}"#),
            (
                "content_block_delta",
                r#"{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":""}}"#,
            ),
            (
                "content_block_delta",
                r#"{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"Add tax."}}"#,
            ),
            (
                "content_block_delta",
                r#"{"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"EqMB"}}"#,
            ),
            (
                "content_block_stop",
                r#"{"type":"content_block_stop","index":0}"#,
            ),
            (
                "a_later_event",
                r#"{"type":"a_later_event","delta":"other shape","usage":[]}"#,
            ),
            (
                "content_block_start",
                r#"{"type":"content_block_start","index":1,"content_block":{"type":"a_later_block","data":{}}}"#,
            ),
            (
                "content_block_delta",
                r#"{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"not the answer"}}"#,
            ),
            (
                "content_block_stop",
                r#"{"type":"content_block_stop","index":1}"#,
            ),
            (
                "content_block_start",
                r#"{"type":"content_block_start","index":2,"content_block":{"type":"text","text":""}}"#,
            ),
            (
                "content_block_delta",
                r#"{"type":"content_block_delta","index":2,"delta":{"type":"text_delta","text":"Hi."}}"#,
            ),
        ])]);
        let mut seen = Vec::new();
        let response = AnthropicAdapter::new()
            .chat_streamed(
                "claude-opus-5",
                Some("test-key"),
                Some(&format!("http://{address}")),
                vec![Message::user("hi")],
                None,
                &mut |delta| match delta {
                    StreamDelta::Reasoning(text) => seen.push(format!("thinking:{text}")),
                    StreamDelta::Answer(text) => seen.push(format!("answer:{text}")),
                    _ => {}
                },
            )
            .await
            .expect("streamed response");
        assert_eq!(
            seen,
            vec![
                "thinking:",
                "thinking:",
                "thinking:Add tax.",
                "thinking:",
                "answer:Hi."
            ]
        );
        assert_eq!(response.content, "Hi.");
        assert_eq!(
            response.reasoning_details.expect("thinking is kept")[0]["blocks"],
            json!([{"type": "thinking", "thinking": "Add tax.", "signature": "EqMB"}])
        );
    }

    /// Within a run the model gets its thinking back ahead of the tool call it
    /// led to. Once something before a block changes, as when a stale tool
    /// result is cleared, newer models reject that block, so it stays home
    /// and takes the earlier ones with it.
    #[tokio::test]
    async fn thinking_goes_back_with_its_tool_call_until_the_history_changes() {
        let done = || {
            json_reply(json!({
                "model": "claude-opus-5",
                "content": [{"type": "text", "text": "Done."}],
                "usage": {"input_tokens": 4, "output_tokens": 7},
            }))
        };
        let (address, requests) = crate::llm::test_http::serve(vec![
            complete_sse(&[
                (
                    "content_block_start",
                    r#"{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}"#,
                ),
                (
                    "content_block_delta",
                    r#"{"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"first"}}"#,
                ),
                (
                    "content_block_stop",
                    r#"{"type":"content_block_stop","index":0}"#,
                ),
                (
                    "content_block_start",
                    r#"{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_1","name":"inspect","input":{}}}"#,
                ),
                (
                    "content_block_stop",
                    r#"{"type":"content_block_stop","index":1}"#,
                ),
                (
                    "message_delta",
                    r#"{"type":"message_delta","delta":{"stop_reason":"tool_use"}}"#,
                ),
            ]),
            json_reply(json!({
                "model": "claude-opus-5",
                "stop_reason": "tool_use",
                "content": [
                    {"type": "thinking", "thinking": "", "signature": "second"},
                    {"type": "tool_use", "id": "toolu_2", "name": "inspect", "input": {}},
                ],
                "usage": {"input_tokens": 4, "output_tokens": 7},
            })),
            done(),
            done(),
        ]);
        let base_url = format!("http://{address}");
        let follow_up = |reply: ChatResponse, id: &str| {
            [
                Message::assistant_with_tool_calls(
                    reply.content,
                    reply.tool_calls.expect("a tool call"),
                )
                .with_reasoning_details(reply.reasoning_details.expect("thinking is kept")),
                Message::tool_result(id, "rows: 12"),
            ]
        };
        let sent_messages = || {
            let request = requests.recv().expect("a request");
            let (_, body) = request.split_once("\r\n\r\n").expect("a body");
            let body: serde_json::Value = serde_json::from_str(body).expect("a JSON body");
            body["messages"].clone()
        };

        let mut history = vec![
            Message::system("Be brief."),
            Message::user("Check both sheets."),
        ];
        let first = AnthropicAdapter::new()
            .chat_streamed(
                "claude-opus-5",
                Some("test-key"),
                Some(&base_url),
                history.clone(),
                None,
                &mut |_| {},
            )
            .await
            .expect("thinking then a tool call");
        sent_messages();
        history.extend(follow_up(first, "toolu_1"));

        let second = plain_chat(&base_url, history.clone()).await;
        assert_eq!(
            sent_messages()[1]["content"],
            json!([
                {"type": "thinking", "thinking": "", "signature": "first"},
                {"type": "tool_use", "id": "toolu_1", "name": "inspect", "input": {},
                    "cache_control": {"type": "ephemeral"}},
            ])
        );
        history.extend(follow_up(second, "toolu_2"));

        plain_chat(&base_url, history.clone()).await;
        let sent = sent_messages();
        assert_eq!(sent[1]["content"][0]["signature"], "first");
        assert_eq!(sent[3]["content"][0]["signature"], "second");

        history[3].content = "[cleared]".to_string();
        plain_chat(&base_url, history).await;
        let sent = sent_messages();
        assert_eq!(sent[1]["content"][0]["type"], "tool_use");
        assert_eq!(sent[3]["content"][0]["type"], "tool_use");
    }

    /// Thinking alone is no answer: the stream reports an incomplete reply,
    /// and the plain reply holds no complete text.
    #[tokio::test]
    async fn a_reply_that_only_thinks_is_not_an_answer() {
        let (address, _requests) = crate::llm::test_http::serve(vec![
            complete_sse(&[
                (
                    "content_block_start",
                    r#"{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}"#,
                ),
                (
                    "message_delta",
                    r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"}}"#,
                ),
            ]),
            json_reply(json!({
                "model": "claude-opus-5",
                "stop_reason": "end_turn",
                "content": [{"type": "thinking", "thinking": "Hm.", "signature": "EqMB"}],
                "usage": {"input_tokens": 4, "output_tokens": 7},
            })),
        ]);
        let base_url = format!("http://{address}");
        let error = AnthropicAdapter::new()
            .chat_streamed(
                "claude-opus-5",
                Some("test-key"),
                Some(&base_url),
                vec![Message::user("hi")],
                None,
                &mut |_| {},
            )
            .await
            .expect_err("thinking is not an answer");
        assert!(error.is::<crate::llm::IncompleteReply>(), "{error}");
        let plain = plain_chat(&base_url, vec![Message::user("hi")]).await;
        assert_eq!(plain.content, "");
        assert_eq!(plain.complete_text(), None);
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
