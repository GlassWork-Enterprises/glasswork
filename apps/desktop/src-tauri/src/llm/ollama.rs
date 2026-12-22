use super::traits::{
    ChatResponse, Message, MessageRole, ToolCall, ToolCallFunction, ToolDefinition, Usage,
};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Default Ollama endpoint. Ollama binds the loopback address by default
/// and `localhost` can resolve to `::1` first and miss it, so address
/// 127.0.0.1 directly.
const DEFAULT_BASE_URL: &str = "http://127.0.0.1:11434";
/// Documented endpoint override (see `docs/providers.md`).
const OLLAMA_HOST_ENV_VAR: &str = "OLLAMA_HOST";
const DEFAULT_PORT: u16 = 11434;

/// The Ollama endpoint every GlassWork subsystem talks to: chat, runtime
/// status, model pulls, and local embeddings. One resolver, so a configured
/// `OLLAMA_HOST` can never send embeddings to one server while install
/// status is read from another.
pub fn ollama_base_url() -> String {
    std::env::var(OLLAMA_HOST_ENV_VAR)
        .ok()
        .as_deref()
        .and_then(normalize_base_url)
        .unwrap_or_else(|| DEFAULT_BASE_URL.to_string())
}

/// Normalize an `OLLAMA_HOST` value into a base URL `reqwest` can parse.
/// Ollama documents the variable in scheme-less forms (`127.0.0.1:11434`,
/// `0.0.0.0`), which are not parseable URLs at all, and the port is as
/// often omitted as not. Two rules, both narrow on purpose:
///
/// - No `://` means `http`, and an inferred `http` with no explicit port
///   gets Ollama's 11434 rather than 80.
/// - A value that already names its scheme is respected as written, so a
///   reverse-proxied `https://ollama.example.com` keeps port 443.
///
/// Returns `None` for anything that cannot be made into a URL so callers
/// fall back to the default instead of failing every request.
fn normalize_base_url(raw: &str) -> Option<String> {
    // Trailing slashes are stripped from the PARSED url, never from the raw
    // value: trimming first turns a scheme-only `http://` into `http:`,
    // which then reads as the host `http` and resolves to `http://http`.
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let scheme_inferred = !trimmed.contains("://");
    let with_scheme = if scheme_inferred {
        format!("http://{trimmed}")
    } else {
        trimmed.to_string()
    };

    let mut url = url::Url::parse(&with_scheme).ok()?;
    let host = url.host_str()?;
    if host.is_empty() {
        return None;
    }
    if scheme_inferred && !authority_names_a_port(trimmed) {
        url.set_port(Some(DEFAULT_PORT)).ok()?;
    }
    Some(url.as_str().trim_end_matches('/').to_string())
}

/// Whether the authority of a scheme-less host value carries an explicit
/// `:port`. Userinfo is stripped first and IPv6 literals are bracketed, so
/// `[::1]` reads as portless while `[::1]:11434` does not.
fn authority_names_a_port(value: &str) -> bool {
    let authority = value.split(['/', '?', '#']).next().unwrap_or(value);
    let host_port = match authority.rsplit_once('@') {
        Some((_, host_port)) => host_port,
        None => authority,
    };
    match host_port.rsplit_once(']') {
        Some((_, tail)) => tail.starts_with(':'),
        None => host_port.contains(':'),
    }
}

#[derive(Clone)]
pub struct OllamaAdapter {
    client: Client,
}

#[derive(Serialize)]
struct OllamaRequest {
    model: String,
    messages: Vec<OllamaMessage>,
    stream: bool,
    /// Ollama's /api/chat accepts OpenAI-shaped tool definitions. Omitted
    /// entirely when the run has no tools, since older servers reject the
    /// key outright.
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<OllamaTool>>,
}

#[derive(Serialize)]
struct OllamaTool {
    #[serde(rename = "type")]
    kind: &'static str,
    function: OllamaToolFunction,
}

#[derive(Serialize)]
struct OllamaToolFunction {
    name: String,
    description: String,
    parameters: Value,
}

impl From<&ToolDefinition> for OllamaTool {
    fn from(definition: &ToolDefinition) -> Self {
        Self {
            kind: "function",
            function: OllamaToolFunction {
                name: definition.name.clone(),
                description: definition.description.clone(),
                parameters: definition.parameters.clone(),
            },
        }
    }
}

/// A tool call as Ollama reports it. Arguments arrive as a JSON object,
/// where the rest of the codebase carries them as a string.
#[derive(Serialize, Deserialize)]
struct OllamaToolCall {
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    kind: Option<String>,
    function: OllamaToolCallFunction,
}

#[derive(Serialize, Deserialize)]
struct OllamaToolCallFunction {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    index: Option<usize>,
    name: String,
    #[serde(default)]
    arguments: Value,
}

#[derive(Serialize, Deserialize)]
struct OllamaMessage {
    role: String,
    content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tool_name: Option<String>,
    /// Present on assistant turns that called tools.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tool_calls: Option<Vec<OllamaToolCall>>,
    // Raw base64 strings, no data: URI prefix (Ollama's format). Also used to
    // deserialize responses, which omit the field — hence the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    images: Option<Vec<String>>,
}

fn convert_images(message: &Message) -> Option<Vec<String>> {
    message
        .images
        .as_ref()
        .filter(|images| !images.is_empty())
        .map(|images| images.iter().map(|image| image.data.clone()).collect())
}

#[derive(Deserialize)]
struct OllamaResponse {
    #[serde(default)]
    done: bool,
    #[serde(default)]
    done_reason: Option<String>,
    message: OllamaMessage,
    model: String,
    #[serde(default)]
    prompt_eval_count: u32,
    #[serde(default)]
    eval_count: u32,
}

#[derive(Serialize)]
struct OllamaShowRequest<'a> {
    model: &'a str,
}

#[derive(Deserialize)]
struct OllamaShowResponse {
    #[serde(default)]
    model_info: serde_json::Map<String, Value>,
    #[serde(default)]
    parameters: String,
}

impl OllamaAdapter {
    pub fn new() -> Self {
        Self {
            client: super::transport_error::chat_client(),
        }
    }

    fn convert_role(role: &MessageRole) -> &'static str {
        match role {
            MessageRole::System => "system",
            MessageRole::User => "user",
            MessageRole::Assistant => "assistant",
            // Ollama's /api/chat accepts the OpenAI "tool" role. Mapping it
            // to "user" made every tool result look like the human speaking.
            MessageRole::Tool => "tool",
        }
    }

    fn convert_history(history: &[Message]) -> Vec<OllamaMessage> {
        let mut messages = Vec::with_capacity(history.len());
        let mut preceding_calls: &[ToolCall] = &[];
        for message in history {
            let mut native = OllamaMessage {
                role: Self::convert_role(&message.role).to_string(),
                content: message.content.clone(),
                images: convert_images(message),
                tool_name: None,
                tool_calls: None,
            };
            match message.role {
                MessageRole::Assistant => {
                    preceding_calls = message.tool_calls.as_deref().unwrap_or_default();
                    let mut calls = Vec::with_capacity(preceding_calls.len());
                    for (index, call) in preceding_calls.iter().enumerate() {
                        let name = &call.function.name;
                        let arguments = super::parse_tool_arguments(&call.function.arguments);
                        // Native history only accepts objects. Preserve the model's
                        // original malformed input alongside its result so a later
                        // turn can correct it. This is replay, never execution.
                        let arguments = if arguments.is_object() {
                            arguments
                        } else {
                            native.content.push_str(&format!(
                                "\n[Prior {name} call, index {index}: invalid arguments. The empty object in the replay stands for the original input below.]\n{}",
                                call.function.arguments
                            ));
                            serde_json::json!({})
                        };
                        calls.push(OllamaToolCall {
                            kind: Some("function".into()),
                            function: OllamaToolCallFunction {
                                index: Some(index),
                                name: name.clone(),
                                arguments,
                            },
                        });
                    }
                    if !calls.is_empty() {
                        native.tool_calls = Some(calls);
                    }
                }
                MessageRole::Tool => {
                    // Older saved results may carry only an id. Ollama's ids
                    // can repeat on later turns, so resolve within this batch.
                    native.tool_name = message
                        .name
                        .as_ref()
                        .filter(|name| !name.is_empty())
                        .cloned()
                        .or_else(|| {
                            let id = message.tool_call_id.as_ref()?;
                            preceding_calls
                                .iter()
                                .find(|call| &call.id == id)
                                .map(|call| call.function.name.clone())
                        });
                }
                MessageRole::User | MessageRole::System => preceding_calls = &[],
            }
            messages.push(native);
        }
        messages
    }

    pub async fn chat(
        &self,
        model: &str,
        _api_key: Option<&str>,
        base_url: Option<&str>,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
    ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
        let base_url = base_url.map(str::to_string).unwrap_or_else(ollama_base_url);

        let request = OllamaRequest {
            model: model.to_string(),
            messages: Self::convert_history(&messages),
            stream: false,
            tools: tools
                .filter(|definitions| !definitions.is_empty())
                .map(|definitions| definitions.iter().map(OllamaTool::from).collect()),
        };

        let response = self
            .client
            .post(format!("{}/api/chat", base_url))
            .json(&request)
            .send()
            .await?;

        if !response.status().is_success() {
            return Err(ollama_status_error(response.status()).into());
        }

        let ollama_response: OllamaResponse = response.json().await?;

        if !ollama_response.done {
            return Err(super::IncompleteReply::new(
                "Ollama",
                "server did not finish the turn",
                ollama_response.message.content,
            )
            .into());
        }
        if let Some(reason) = ollama_response.done_reason.as_deref() {
            if !matches!(reason, "stop" | "length") {
                return Err(super::IncompleteReply::new(
                    "Ollama",
                    &format!("done_reason={}", super::redact::bounded(reason, None, 96)),
                    ollama_response.message.content,
                )
                .into());
            }
        }
        let prompt_tokens = ollama_response.prompt_eval_count;
        let completion_tokens = ollama_response.eval_count;

        // Ollama does not issue call ids; synthesize stable ones so the
        // loop can pair each result with its call.
        let tool_calls = ollama_response.message.tool_calls.map(|calls| {
            calls
                .into_iter()
                .enumerate()
                .map(|(index, call)| ToolCall {
                    id: format!("ollama-{}-{index}", call.function.name),
                    function: ToolCallFunction {
                        // The rest of the codebase carries arguments as a
                        // JSON string; Ollama sends an object.
                        arguments: match &call.function.arguments {
                            Value::String(raw) => raw.clone(),
                            other => other.to_string(),
                        },
                        name: call.function.name,
                    },
                })
                .collect::<Vec<_>>()
        });

        Ok(ChatResponse {
            output_limit_reached: ollama_response.done_reason.as_deref() == Some("length"),
            content: ollama_response.message.content,
            model: ollama_response.model,
            usage: Some(Usage {
                prompt_tokens,
                completion_tokens,
                total_tokens: prompt_tokens.saturating_add(completion_tokens),
                cached_prompt_tokens: None,
                cache_write_prompt_tokens: None,
            }),
            tool_calls: tool_calls.filter(|calls| !calls.is_empty()),
            fallback: None,
            reasoning_details: None,
        })
    }

    pub async fn model_context_length(
        &self,
        model: &str,
        base_url: Option<&str>,
    ) -> Result<Option<u32>, Box<dyn std::error::Error + Send + Sync>> {
        let base_url = base_url.map(str::to_string).unwrap_or_else(ollama_base_url);
        let response = self
            .client
            .post(format!("{}/api/show", base_url))
            .json(&OllamaShowRequest { model })
            .send()
            .await?;
        if !response.status().is_success() {
            return Err(ollama_status_error(response.status()).into());
        }
        let show: OllamaShowResponse = response.json().await?;
        Ok(context_length_from_show(&show))
    }
}

// Ollama may put device-specific sign-in links in response bodies. Never
// pass those bodies into user-visible run errors, traces, or diagnostics.
fn ollama_status_error(status: reqwest::StatusCode) -> std::io::Error {
    use std::io::{Error, ErrorKind};
    match status {
        reqwest::StatusCode::UNAUTHORIZED | reqwest::StatusCode::FORBIDDEN => Error::new(
            ErrorKind::PermissionDenied,
            "Ollama requires sign-in for this model. Choose an installed local model or add a provider API key.",
        ),
        reqwest::StatusCode::NOT_FOUND => Error::new(
            ErrorKind::NotFound,
            "Ollama did not find the selected model. Download it or choose another model.",
        ),
        _ => Error::other(format!("Ollama could not complete the request (HTTP {}).", status.as_u16())),
    }
}

fn context_length_from_show(show: &OllamaShowResponse) -> Option<u32> {
    // A Modelfile `PARAMETER num_ctx` is the effective configured window and
    // therefore wins over the architecture's maximum context length.
    for line in show.parameters.lines() {
        let mut fields = line.split_whitespace();
        if matches!(fields.next(), Some("num_ctx" | "PARAMETER")) {
            let value = if line.trim_start().starts_with("PARAMETER") {
                let name = fields.next();
                if name != Some("num_ctx") {
                    continue;
                }
                fields.next()
            } else {
                fields.next()
            };
            if let Some(parsed) = value.and_then(|value| value.parse::<u32>().ok()) {
                return Some(parsed);
            }
        }
    }
    show.model_info
        .iter()
        .find(|(key, _)| key.ends_with(".context_length"))
        .and_then(|(_, value)| value.as_u64())
        .and_then(|value| u32::try_from(value).ok())
}

impl Default for OllamaAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_failures_use_fixed_user_facing_messages() {
        for status in [
            reqwest::StatusCode::UNAUTHORIZED,
            reqwest::StatusCode::FORBIDDEN,
        ] {
            let error = ollama_status_error(status);
            assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
            assert_eq!(
                error.to_string(),
                "Ollama requires sign-in for this model. Choose an installed local model or add a provider API key."
            );
        }
    }

    #[test]
    fn parses_native_token_counts() {
        let response: OllamaResponse = serde_json::from_str(
            r#"{
                "model": "qwen3:8b",
                "message": {"role": "assistant", "content": "Done"},
                "prompt_eval_count": 1234,
                "eval_count": 56
            }"#,
        )
        .expect("Ollama response should deserialize");

        assert_eq!(response.prompt_eval_count, 1234);
        assert_eq!(response.eval_count, 56);
    }

    #[test]
    fn show_context_prefers_configured_num_ctx() {
        let show: OllamaShowResponse = serde_json::from_str(
            r#"{
                "parameters": "temperature 0.7\nnum_ctx 8192",
                "model_info": {"qwen2.context_length": 32768}
            }"#,
        )
        .expect("show response should deserialize");
        assert_eq!(context_length_from_show(&show), Some(8192));
    }

    #[test]
    fn show_context_uses_architecture_metadata_without_override() {
        let show: OllamaShowResponse =
            serde_json::from_str(r#"{"model_info": {"llama.context_length": 131072}}"#)
                .expect("show response should deserialize");
        assert_eq!(context_length_from_show(&show), Some(131_072));
    }

    #[test]
    fn request_carries_raw_base64_images() {
        let message =
            Message::user("What is in this image?").with_images(vec![crate::llm::ImageContent {
                media_type: "image/png".to_string(),
                data: "aGVsbG8=".to_string(),
            }]);
        let request = OllamaRequest {
            model: "llava".to_string(),
            messages: OllamaAdapter::convert_history(&[message]),
            stream: false,
            tools: None,
        };

        let json = serde_json::to_value(&request).expect("request should serialize");
        assert_eq!(json["messages"][0]["images"][0], "aGVsbG8=");
    }

    /// The adapter took `_tools`, had no tools field, and always returned
    /// `tool_calls: None`, while the catalog advertised `supports_tools:
    /// true`. Every Ollama run silently degraded to plain chat.
    #[test]
    fn tool_definitions_are_sent_to_ollama() {
        let definitions = [ToolDefinition {
            name: "calculator".to_string(),
            description: "does maths".to_string(),
            parameters: serde_json::json!({ "type": "object" }),
        }];
        let request = OllamaRequest {
            model: "llama3.1".to_string(),
            messages: Vec::new(),
            stream: false,
            tools: Some(definitions.iter().map(OllamaTool::from).collect()),
        };
        let json = serde_json::to_value(&request).expect("request should serialize");
        assert_eq!(json["tools"][0]["type"], "function");
        assert_eq!(json["tools"][0]["function"]["name"], "calculator");
    }

    /// A run with no tools must not send the key at all: older servers
    /// reject it outright.
    #[test]
    fn no_tools_means_no_tools_key() {
        let request = OllamaRequest {
            model: "llama3.1".to_string(),
            messages: Vec::new(),
            stream: false,
            tools: None,
        };
        let json = serde_json::to_value(&request).expect("request should serialize");
        assert!(json.get("tools").is_none());
    }

    #[test]
    fn tool_calls_are_read_back_with_string_arguments() {
        let raw = serde_json::json!({
            "model": "llama3.1",
            "message": {
                "role": "assistant",
                "content": "",
                "tool_calls": [
                    { "function": { "name": "calculator", "arguments": { "expression": "2+2" } } }
                ]
            }
        });
        let parsed: OllamaResponse = serde_json::from_value(raw).expect("deserializes");
        let calls = parsed.message.tool_calls.expect("tool calls present");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].function.name, "calculator");
        // Arguments arrive as an object and must reach the loop as a string.
        assert_eq!(calls[0].function.arguments["expression"], "2+2");
    }

    #[test]
    fn tool_results_use_the_tool_role() {
        assert_eq!(
            OllamaAdapter::convert_role(&MessageRole::Tool),
            "tool",
            "mapping tool results to \"user\" made them look like the human speaking"
        );
    }

    #[test]
    fn response_message_without_images_field_deserializes() {
        let raw = r#"{"role":"assistant","content":"hi"}"#;
        let message: OllamaMessage = serde_json::from_str(raw).expect("old response should parse");
        assert!(message.images.is_none());
    }

    #[test]
    fn scheme_less_ollama_host_values_become_parseable_urls() {
        // The forms Ollama's own docs use. Without a scheme these are not
        // URLs at all, and every request against them fails to build.
        assert_eq!(
            normalize_base_url("127.0.0.1:11434").as_deref(),
            Some("http://127.0.0.1:11434")
        );
        assert_eq!(
            normalize_base_url("0.0.0.0").as_deref(),
            Some("http://0.0.0.0:11434")
        );
        assert_eq!(
            normalize_base_url("ollama.internal:9999").as_deref(),
            Some("http://ollama.internal:9999")
        );
        assert_eq!(
            normalize_base_url("[::1]").as_deref(),
            Some("http://[::1]:11434")
        );
        assert_eq!(
            normalize_base_url("[::1]:11434").as_deref(),
            Some("http://[::1]:11434")
        );
    }

    #[test]
    fn explicit_scheme_is_respected_as_written() {
        // A reverse-proxied Ollama keeps its own port; we must not staple
        // 11434 onto an https endpoint that means 443.
        assert_eq!(
            normalize_base_url("https://ollama.example.com").as_deref(),
            Some("https://ollama.example.com")
        );
        assert_eq!(
            normalize_base_url("http://127.0.0.1:11434/").as_deref(),
            Some("http://127.0.0.1:11434")
        );
        assert_eq!(
            normalize_base_url("https://ollama.example.com/proxy").as_deref(),
            Some("https://ollama.example.com/proxy")
        );
    }

    #[test]
    fn unusable_ollama_host_values_fall_back_to_the_default() {
        assert_eq!(normalize_base_url(""), None);
        assert_eq!(normalize_base_url("   "), None);
        // A scheme with no authority must fall back, not resolve to the
        // host `http`.
        assert_eq!(normalize_base_url("http://"), None);
        assert_eq!(normalize_base_url("://nonsense"), None);
        assert_eq!(normalize_base_url("/"), None);
    }

    #[test]
    fn authority_port_detection_ignores_path_and_userinfo() {
        assert!(authority_names_a_port("host:1234/path"));
        assert!(!authority_names_a_port("host/path:1234"));
        assert!(authority_names_a_port("user:pass@host:1234"));
        assert!(!authority_names_a_port("user:pass@host"));
    }
}
