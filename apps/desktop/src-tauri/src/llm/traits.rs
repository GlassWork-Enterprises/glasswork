use crate::model_catalog::ReasoningEffort;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageRole {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCall {
    pub id: String,
    pub function: ToolCallFunction,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallFunction {
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub parameters: serde_json::Value,
}

/// An image attached to a message. `data` is base64-encoded bytes without a
/// `data:` URI prefix; adapters add whatever wrapper their wire format needs.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageContent {
    pub media_type: String,
    pub data: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub role: MessageRole,
    pub content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub images: Option<Vec<ImageContent>>,
    /// Provider reasoning state: Responses reasoning items, compatible
    /// reasoning_content, and per-call state such as Gemini thought signatures.
    /// Each envelope is tagged by
    /// its owning adapter and scoped to its model; other adapters ignore
    /// it so state never leaks across providers on a model switch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_details: Option<Vec<serde_json::Value>>,
    /// User-role text the host wrote (nudges, reminders), not the user.
    /// Providers still receive it as a user message; it only stops adapters
    /// that scope protocol state to the user's turn from treating it as a
    /// turn boundary (see [`Message::host_reminder`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub host_authored: bool,
}

impl Message {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::System,
            content: content.into(),
            tool_calls: None,
            tool_call_id: None,
            name: None,
            images: None,
            reasoning_details: None,
            host_authored: false,
        }
    }
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::User,
            content: content.into(),
            tool_calls: None,
            tool_call_id: None,
            name: None,
            images: None,
            reasoning_details: None,
            host_authored: false,
        }
    }
    /// A host-authored reminder in the user role: the wire sees a user
    /// message, but the user's turn — and any turn-scoped provider state —
    /// continues across it.
    pub fn host_reminder(content: impl Into<String>) -> Self {
        Self {
            host_authored: true,
            ..Self::user(content)
        }
    }
    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::Assistant,
            content: content.into(),
            tool_calls: None,
            tool_call_id: None,
            name: None,
            images: None,
            reasoning_details: None,
            host_authored: false,
        }
    }
    pub fn assistant_with_tool_calls(
        content: impl Into<String>,
        tool_calls: Vec<ToolCall>,
    ) -> Self {
        Self {
            role: MessageRole::Assistant,
            content: content.into(),
            tool_calls: Some(tool_calls),
            tool_call_id: None,
            name: None,
            images: None,
            reasoning_details: None,
            host_authored: false,
        }
    }
    pub fn tool_result(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::Tool,
            content: content.into(),
            tool_calls: None,
            tool_call_id: Some(tool_call_id.into()),
            name: None,
            images: None,
            reasoning_details: None,
            host_authored: false,
        }
    }

    pub fn tool_result_with_name(
        tool_call_id: impl Into<String>,
        name: impl Into<String>,
        content: impl Into<String>,
    ) -> Self {
        Self {
            role: MessageRole::Tool,
            content: content.into(),
            tool_calls: None,
            tool_call_id: Some(tool_call_id.into()),
            name: Some(name.into()),
            images: None,
            reasoning_details: None,
            host_authored: false,
        }
    }

    pub fn with_images(mut self, images: Vec<ImageContent>) -> Self {
        self.images = if images.is_empty() {
            None
        } else {
            Some(images)
        };
        self
    }

    pub fn with_reasoning_details(mut self, details: Vec<serde_json::Value>) -> Self {
        self.reasoning_details = if details.is_empty() {
            None
        } else {
            Some(details)
        };
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelFallback {
    pub from_provider_type: String,
    pub from_model: String,
    pub to_provider_type: String,
    pub to_model: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatResponse {
    /// The provider exhausted its output allowance. Content may be useful,
    /// but neither it nor any truncated tool call establishes completion.
    /// Missing in older recorded cassettes means no reported limit.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub output_limit_reached: bool,
    pub content: String,
    pub model: String,
    pub usage: Option<Usage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback: Option<ModelFallback>,
    /// Provider reasoning state to attach to the assistant history message
    /// (see [`Message::reasoning_details`]). The owning adapter controls
    /// which envelopes can be replayed on its wire surface.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_details: Option<Vec<serde_json::Value>>,
}

impl ChatResponse {
    /// A standalone text operation cannot publish partial output or execute tools.
    pub(crate) fn complete_text(&self) -> Option<&str> {
        let text = self.content.trim();
        if self.output_limit_reached
            || self
                .tool_calls
                .as_ref()
                .is_some_and(|calls| !calls.is_empty())
            || text.is_empty()
        {
            return None;
        }
        Some(text)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    pub total_tokens: u32,
    /// Of `prompt_tokens`, how many the provider served from its prompt cache.
    /// None means the provider reported no figure, never zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_prompt_tokens: Option<u32>,
    /// Of `prompt_tokens`, how many the provider wrote to its prompt cache,
    /// billed above the input rate. None means no figure, never zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_prompt_tokens: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    pub context_length: Option<u32>,
    pub supports_vision: bool,
    pub supports_tools: bool,
}

/// One streamed fragment forwarded to [`ChatClient::chat_streamed`]'s
/// callback. Kind-tagged so reasoning-model output (GLM/DeepSeek-style
/// `reasoning_content`, OpenRouter `reasoning`) and early tool-call
/// visibility ride the same channel as answer text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamDelta<'a> {
    /// Assistant answer text.
    Answer(&'a str),
    /// Model reasoning/thinking text. Preview-only: never part of the
    /// returned [`ChatResponse::content`]. Empty when the provider reports
    /// thinking without its text: nothing to show, but the model is working,
    /// so it refreshes the stall clock.
    Reasoning(&'a str),
    /// The model started writing a tool call with this function name.
    /// Emitted once per tool call, when the name first arrives.
    ToolCallPending(&'a str),
    /// One fragment of a tool call's JSON arguments as it streams. The
    /// model is working: a long `text_edit` or `spreadsheet_edit` argument
    /// stream must refresh the stall clock like answer text does.
    ToolCallArguments(&'a str),
    /// Provider lifecycle information that is useful to the user but is not
    /// model output. It must not reset the model-output stall clock.
    Progress(&'a str),
    /// The adapter's retry policy is about to wait and resend a request
    /// that produced no output yet: provider, cause, wait and attempt
    /// number. Always shown to the user. The policy bounds its own waits,
    /// so this refreshes the stall clock: a Retry-After chain is not a hung
    /// provider.
    ProviderRetry(&'a str),
}

/// Which model a request goes to, and how to reach it.
///
/// `provider`, `model`, `api_key` and `base_url` travelled as four loose
/// strings on every method of [`ChatClient`], repeated across three
/// signatures and every implementation. Carrying them together makes the
/// parameter clump one value, and gives managed-provider aliasing
/// (`glasswork_cloud` vs `glasswork_pro`) a single home instead of the four
/// scattered string comparisons it had.
#[derive(Debug, Clone, Copy)]
pub struct ModelTarget<'a> {
    pub provider: &'a str,
    pub model: &'a str,
    pub api_key: Option<&'a str>,
    pub base_url: Option<&'a str>,
    /// The level the user chose. Sent only where the catalog says this
    /// provider/model pair takes it.
    pub effort: Option<ReasoningEffort>,
}

/// True when `provider` routes through the hosted GlassWork account
/// service. The legacy `glasswork_cloud` id still appears in saved settings,
/// so both spellings mean the same provider — a fact that was spelled out as
/// a pair of string comparisons in four different modules.
pub fn is_managed_provider(provider: &str) -> bool {
    matches!(provider, "glasswork_pro" | "glasswork_cloud")
}

impl<'a> ModelTarget<'a> {
    pub fn new(
        provider: &'a str,
        model: &'a str,
        api_key: Option<&'a str>,
        base_url: Option<&'a str>,
    ) -> Self {
        Self {
            provider,
            model,
            api_key,
            base_url,
            effort: None,
        }
    }

    pub fn with_effort(mut self, effort: Option<ReasoningEffort>) -> Self {
        self.effort = effort;
        self
    }

    /// The chosen level if this provider/model pair takes it.
    pub fn accepted_effort(&self) -> Option<ReasoningEffort> {
        crate::model_catalog::accepted_effort(self.provider, self.model, self.effort)
    }

    /// True when this target routes through the hosted GlassWork account
    /// service.
    pub fn is_managed(&self) -> bool {
        is_managed_provider(self.provider)
    }
}

/// Provider-agnostic chat surface that the agent loop programs against.
///
/// `LlmManager` is the production implementation (it dispatches to the
/// right provider adapter); tests inject scripted mock implementations
/// (`ScriptedChatClient`) so the loop can be exercised end-to-end without
/// API keys, network access, or a running desktop app.
///
/// Object-safe so the agent can hold an `Arc<dyn ChatClient>`. Model listing
/// and connection testing stay on the host manager, outside the agent loop.
#[async_trait::async_trait]
pub trait ChatClient: Send + Sync {
    async fn chat(
        &self,
        target: ModelTarget<'_>,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
    ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>>;

    /// Streaming variant of [`ChatClient::chat`]: kind-tagged deltas are
    /// forwarded to `on_delta` as they arrive and the complete response —
    /// including any tool calls — is returned at the end. The default
    /// implementation is the plain request, so mocks and providers without
    /// SSE keep identical semantics minus the deltas.
    async fn chat_streamed(
        &self,
        target: ModelTarget<'_>,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
        on_delta: &mut (dyn for<'a> FnMut(StreamDelta<'a>) + Send),
    ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
        let _ = on_delta;
        self.chat(target, messages, tools).await
    }

    /// Variant for prompts that will never be re-sent (the compaction
    /// summariser is the main caller): providers that write prompt-cache
    /// entries must skip them here, since a cache write costs more than an
    /// uncached read and nothing will read the entry back. The default is
    /// the plain request — only cache-writing providers need to override.
    async fn chat_one_shot(
        &self,
        target: ModelTarget<'_>,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
    ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
        self.chat(target, messages, tools).await
    }
}
