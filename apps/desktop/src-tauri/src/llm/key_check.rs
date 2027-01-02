//! Proves a pasted provider key works before GlassWork stores it: one short
//! chat request to the model the key will run, through the same adapters a
//! Workroom run uses, sorted into the few outcomes the first-run screen
//! explains. The provider's own message always rides along as `detail`.

use serde::Serialize;
use std::time::Duration;

use super::openai_compat::RequestSurface;
use super::{ChatClient, Message, ModelTarget, ProviderRefusal};

/// How long a check waits for the provider before calling it unreachable.
/// A cold provider answering a one-word prompt takes seconds; the adapters'
/// own connect retries (1/3/7 s) finish inside this bound.
pub const KEY_CHECK_TIMEOUT: Duration = Duration::from_secs(45);

/// The whole request. Short on purpose: the check costs a few tokens.
const KEY_CHECK_PROMPT: &str = "Reply with the single word OK.";

/// Bound on the provider detail shown under the outcome.
const MAX_DETAIL_CHARS: usize = 600;

/// What providers say when they refuse the key itself, lowercased: the
/// access copy the OpenAI-compatible adapters write on HTTP 401/403 ("The
/// provider rejected access."), Anthropic's `invalid x-api-key`, Google's
/// `API key not valid`, Groq's `Invalid API Key`, Mistral's `Unauthorized`,
/// DeepSeek's `Authentication Fails`, OpenRouter's `No auth credentials`.
const REJECTED_KEY_PHRASES: &[&str] = &[
    "did not accept the api key",
    "api key",
    "api_key",
    "x-api-key",
    "unauthorized",
    "authentication",
    "auth credentials",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyCheckOutcome {
    /// The model answered: the key works.
    Ok,
    /// The provider refused the key.
    InvalidKey,
    /// The key is accepted but the account needs credit or a plan change.
    Billing,
    /// No answer: offline, DNS, refused connection, or the timeout.
    Unreachable,
    /// Anything else (unknown model, rate limit); `detail` says what.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyCheck {
    pub outcome: KeyCheckOutcome,
    /// The provider's message, scrubbed of the key and bounded; `None` on Ok.
    pub detail: Option<String>,
}

/// Send the check through `client` and classify the result. Never stores
/// the key: the caller saves it only after an `Ok`.
pub async fn check_api_key(
    client: &dyn ChatClient,
    target: ModelTarget<'_>,
    timeout: Duration,
) -> KeyCheck {
    let api_key = target.api_key;
    let request = client.chat_one_shot(target, vec![Message::user(KEY_CHECK_PROMPT)], None);
    match tokio::time::timeout(timeout, request).await {
        Ok(Ok(_)) => KeyCheck {
            outcome: KeyCheckOutcome::Ok,
            detail: None,
        },
        Ok(Err(error)) => {
            let message = error.to_string();
            KeyCheck {
                outcome: classify(&message),
                detail: Some(super::redact::bounded(
                    provider_detail(&message),
                    api_key,
                    MAX_DETAIL_CHARS,
                )),
            }
        }
        Err(_) => KeyCheck {
            outcome: KeyCheckOutcome::Unreachable,
            detail: Some(format!("No answer within {} seconds.", timeout.as_secs())),
        },
    }
}

/// The provider's words without the advice the adapters append for an
/// agent run ("Check the API key in Settings > Models … GlassWork did not
/// retry"), which points away from the screen that asked. Classification
/// still reads the whole message.
fn provider_detail(message: &str) -> &str {
    let refusals = [
        ProviderRefusal::Billing,
        ProviderRefusal::InvalidKey,
        ProviderRefusal::Permission,
    ];
    [RequestSurface::Plain, RequestSurface::Streamed]
        .into_iter()
        .flat_map(|surface| refusals.map(|refusal| surface.refusal_reason(refusal)))
        .find_map(|reason| message.strip_suffix(reason))
        .map_or(message, str::trim_end)
}

/// Billing first: an unfunded account's message often names the key too.
fn classify(message: &str) -> KeyCheckOutcome {
    if super::is_permanent_billing_error(message) {
        return KeyCheckOutcome::Billing;
    }
    if super::transport_error::names_unanswered_request(message) {
        return KeyCheckOutcome::Unreachable;
    }
    let lower = message.to_lowercase();
    if REJECTED_KEY_PHRASES
        .iter()
        .any(|phrase| lower.contains(phrase))
    {
        return KeyCheckOutcome::InvalidKey;
    }
    KeyCheckOutcome::Failed
}

#[cfg(test)]
mod tests {
    use super::super::test_http::{response, serve};
    use super::super::LlmManager;
    use super::*;

    const KEY: &str = "sk-test-0123456789abcdef";

    async fn check(provider: &str, model: &str, base_url: &str) -> KeyCheck {
        check_api_key(
            &LlmManager::new(),
            ModelTarget::new(provider, model, Some(KEY), Some(base_url)),
            KEY_CHECK_TIMEOUT,
        )
        .await
    }

    fn json(status: &str, body: &str) -> Vec<u8> {
        response(
            status,
            &[("Content-Type", "application/json")],
            body.as_bytes(),
        )
    }

    /// The real adapters against a local provider: the outcome follows the
    /// provider's answer, and the key never comes back in the detail.
    #[tokio::test]
    async fn outcomes_follow_the_providers_answer_through_the_real_adapters() {
        let (address, requests) = serve(vec![json(
            "200 OK",
            r#"{"model":"gpt-5.5","status":"completed","output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"OK"}]}]}"#,
        )]);
        let ok = check("openai", "gpt-5.5", &format!("http://{address}/v1")).await;
        assert_eq!(
            ok,
            KeyCheck {
                outcome: KeyCheckOutcome::Ok,
                detail: None
            }
        );
        let request = requests.recv().unwrap();
        assert!(request.contains(KEY_CHECK_PROMPT), "{request}");
        assert!(request.contains("\"model\":\"gpt-5.5\""), "{request}");

        let (address, _) = serve(vec![json(
            "401 Unauthorized",
            &format!(
                r#"{{"error":{{"message":"Incorrect API key provided: {KEY}.","code":"invalid_api_key"}}}}"#
            ),
        )]);
        let invalid = check("openai", "gpt-5.5", &format!("http://{address}/v1")).await;
        assert_eq!(invalid.outcome, KeyCheckOutcome::InvalidKey, "{invalid:?}");
        let detail = invalid.detail.unwrap();
        assert!(detail.contains("Incorrect API key"), "{detail}");
        assert!(!detail.contains(KEY), "leaked the key: {detail}");

        // OpenAI reports an unfunded account as HTTP 429; it must not be
        // retried or read as a rate limit.
        let (address, _) = serve(vec![json(
            "429 Too Many Requests",
            r#"{"error":{"message":"You exceeded your current quota, please check your plan and billing details.","code":"insufficient_quota"}}"#,
        )]);
        let billing = check("openai", "gpt-5.5", &format!("http://{address}/v1")).await;
        assert_eq!(billing.outcome, KeyCheckOutcome::Billing, "{billing:?}");

        // Anthropic's adapter writes no access copy of its own.
        let (address, _) = serve(vec![json(
            "401 Unauthorized",
            r#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#,
        )]);
        let anthropic = check("anthropic", "claude-opus-5", &format!("http://{address}")).await;
        assert_eq!(
            anthropic.outcome,
            KeyCheckOutcome::InvalidKey,
            "{anthropic:?}"
        );

        // A new Anthropic account starts with no credit: HTTP 400 under the
        // generic invalid_request_error type, named only by its message.
        let (address, _) = serve(vec![json(
            "400 Bad Request",
            r#"{"type":"error","error":{"type":"invalid_request_error","message":"Your credit balance is too low to access the Anthropic API. Please go to Plans & Billing to upgrade or purchase credits."}}"#,
        )]);
        let unfunded = check("anthropic", "claude-opus-5", &format!("http://{address}")).await;
        assert_eq!(unfunded.outcome, KeyCheckOutcome::Billing, "{unfunded:?}");
        assert!(
            unfunded
                .detail
                .unwrap()
                .contains("credit balance is too low"),
            "the provider's words ride along"
        );

        // The OpenAI-compatible adapters' run advice stays out of the detail.
        let (address, _) = serve(vec![json(
            "401 Unauthorized",
            r#"{"error":{"message":"Invalid API Key","type":"invalid_request_error","code":"invalid_api_key"}}"#,
        )]);
        let groq = check(
            "groq",
            "openai/gpt-oss-120b",
            &format!("http://{address}/openai/v1"),
        )
        .await;
        assert_eq!(groq.outcome, KeyCheckOutcome::InvalidKey, "{groq:?}");
        assert_eq!(
            groq.detail.as_deref(),
            Some("GroqCloud API error: Invalid API Key.")
        );

        let (address, _) = serve(vec![json(
            "404 Not Found",
            r#"{"error":{"message":"The model `gpt-9` does not exist or you do not have access to it.","code":"model_not_found"}}"#,
        )]);
        let unknown = check("openai", "gpt-9", &format!("http://{address}/v1")).await;
        assert_eq!(unknown.outcome, KeyCheckOutcome::Failed, "{unknown:?}");
        assert!(unknown.detail.unwrap().contains("gpt-9"));
    }

    /// A `tracing` writer into a shared buffer.
    #[derive(Clone, Default)]
    struct CapturedLog(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for CapturedLog {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Both OpenAI-compatible surfaces log a provider's error body at warn,
    /// which the log file reports quote keeps. A key the provider echoes is
    /// scrubbed there as in the detail, even one no redaction pattern knows.
    #[tokio::test]
    async fn a_key_the_provider_echoes_is_scrubbed_from_the_log() {
        const UNSHAPED: &str = "Zq7Ww2Kp9Lm4Xc8Vb1Nn6Hh3Jj5Tt0";
        let log = CapturedLog::default();
        let writer = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        let _default = tracing::subscriber::set_default(subscriber);
        // Chat Completions (Mistral), then Responses (an OpenAI gpt-6 model).
        for (provider, model) in [("mistral", "mistral-large-latest"), ("openai", "gpt-6-sol")] {
            let (address, _) = serve(vec![json(
                "401 Unauthorized",
                &format!(r#"{{"error":{{"message":"Invalid API key: {UNSHAPED}"}}}}"#),
            )]);
            let result = check_api_key(
                &LlmManager::new(),
                ModelTarget::new(
                    provider,
                    model,
                    Some(UNSHAPED),
                    Some(&format!("http://{address}/v1")),
                ),
                KEY_CHECK_TIMEOUT,
            )
            .await;
            assert_eq!(result.outcome, KeyCheckOutcome::InvalidKey, "{result:?}");
        }
        let text = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
        assert!(text.contains("Mistral AI API error (HTTP 401"), "{text}");
        assert!(
            text.contains("OpenAI Responses API error (HTTP 401"),
            "{text}"
        );
        assert!(text.contains("Invalid API key: [REDACTED]"), "{text}");
        assert!(!text.contains(UNSHAPED), "{text}");
    }

    /// A request nobody answers is "unreachable", never a wrong key: here a
    /// listener that accepts the connection and stays silent past the bound.
    #[tokio::test]
    async fn a_silent_provider_is_unreachable_after_the_bound() {
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let result = check_api_key(
            &LlmManager::new(),
            ModelTarget::new(
                "openai",
                "gpt-5.5",
                Some(KEY),
                Some(&format!("http://{}/v1", silent.local_addr().unwrap())),
            ),
            Duration::from_millis(300),
        )
        .await;
        assert_eq!(result.outcome, KeyCheckOutcome::Unreachable, "{result:?}");
    }

    #[test]
    fn classification_puts_billing_first_and_reads_transport_reports() {
        assert_eq!(
            classify("DeepSeek API error: Insufficient Balance. Check your API key's account."),
            KeyCheckOutcome::Billing
        );
        assert_eq!(
            classify("OpenAI chat request failed (connection): error sending request"),
            KeyCheckOutcome::Unreachable
        );
        assert_eq!(
            classify("Google AI API error: API key not valid. Please pass a valid API key."),
            KeyCheckOutcome::InvalidKey
        );
        assert_eq!(
            classify(
                "OpenAI API error: Rate limit reached. The rate-limit retry budget is exhausted."
            ),
            KeyCheckOutcome::Failed
        );
    }
}
