//! Requests on the person's ChatGPT plan (provider `chatgpt`).
//!
//! The same Responses surface as the OpenAI key route, with these
//! differences: a fresh token from the sign-in for each request instead of a
//! run-long key, one fixed address, always a stream, the request shape of
//! `chatgpt::wire`, and OpenAI's structured error codes read before any
//! general retry or billing rule. A failure here never moves to an API key or
//! another provider: that could cost money nobody chose to spend.

use super::super::openai_compat::{
    OpenAiCompatibleAdapter, ProviderRetryStopped, MAX_CHAT_ATTEMPTS,
};
use super::super::traits::{ChatResponse, Message, StreamDelta, ToolDefinition};
use super::super::transport_error;
use super::{
    build_responses_body, finalize_chat_response, has_reasoning_summary,
    is_reasoning_summary_rejection, strip_reasoning_summary, ParsedOutput, ResponsesTimeoutError,
    RESPONSES_TOTAL_TIMEOUT,
};
use crate::chatgpt::{
    plain_word, scrubbed, wire, Bearer, LimitReached, Refusal, Session, SessionError, PROVIDER_NAME,
};
use reqwest::header::RETRY_AFTER;
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use tokio::time::{sleep, Duration, Instant};

type BoxError = Box<dyn std::error::Error + Send + Sync>;

#[derive(Clone)]
pub(crate) struct ChatGptPlanAdapter {
    responses: OpenAiCompatibleAdapter,
    session: Arc<Session>,
    /// Set for a run's own client; absent for one-off calls.
    run: Option<Arc<RunState>>,
}

/// What one run remembers across its requests, its summaries included.
#[derive(Default)]
struct RunState {
    /// The sign-in the run started on. It never moves to another.
    generation: OnceLock<u64>,
    /// The plan's limit ended the run: nothing more is sent.
    limit_reached: AtomicBool,
}

impl ChatGptPlanAdapter {
    pub(crate) fn new(session: Arc<Session>) -> Self {
        Self {
            responses: OpenAiCompatibleAdapter {
                // Follows no redirect, so the token stays on one host.
                client: transport_error::budgeted_chat_client(),
                config: super::super::providers::chatgpt_config(),
                effort: None,
            },
            session,
            run: None,
        }
    }

    pub(crate) fn for_run(&self) -> Self {
        Self {
            run: Some(Arc::default()),
            ..self.clone()
        }
    }

    /// A plain reply. The plan answers streams only, so this reads one.
    pub(crate) async fn chat(
        &self,
        model: &str,
        base_url: Option<&str>,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
    ) -> Result<ChatResponse, BoxError> {
        self.chat_streamed(model, base_url, messages, tools, &mut |_: StreamDelta<
            '_,
        >| {})
            .await
    }

    pub(crate) async fn chat_streamed(
        &self,
        model: &str,
        base_url: Option<&str>,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
        on_delta: &mut (dyn for<'a> FnMut(StreamDelta<'a>) + Send),
    ) -> Result<ChatResponse, BoxError> {
        if base_url.is_some_and(|url| !url.trim().is_empty()) {
            return Err(stopped(
                "The ChatGPT plan only works with OpenAI's own address, and this model is saved with another one. GlassWork sent nothing. Choose the model again in the model picker.",
            ));
        }
        let mut body = wire::plan_body(build_responses_body(model, &messages, tools, true, None));
        let deadline = Instant::now() + RESPONSES_TOTAL_TIMEOUT;
        let mut attempt = 0;
        loop {
            if self.limit_reached() {
                return Err(LimitReached.into());
            }
            if Instant::now() >= deadline {
                return Err(ResponsesTimeoutError::total(RESPONSES_TOTAL_TIMEOUT).into());
            }
            let bearer = self.bearer().await.map_err(session_stopped)?;
            let answer = tokio::select! {
                biased;
                reason = self.session.ended(bearer.generation) => return Err(session_stopped(reason)),
                answer = self.send(model, &bearer, &mut body, deadline, &mut attempt, on_delta) => answer?,
            };
            if let Some(answer) = answer {
                return Ok(answer);
            }
        }
    }

    fn limit_reached(&self) -> bool {
        self.run
            .as_ref()
            .is_some_and(|run| run.limit_reached.load(Ordering::Relaxed))
    }

    /// The token for the next request, on the sign-in this run started with.
    async fn bearer(&self) -> Result<Bearer, SessionError> {
        let started = self
            .run
            .as_ref()
            .and_then(|run| run.generation.get().copied());
        let bearer = self.session.token(started).await?;
        if let Some(run) = &self.run {
            let _ = run.generation.set(bearer.generation);
        }
        Ok(bearer)
    }

    /// One request. `None` means it was refused in a way worth another try,
    /// and the wait for that try is over.
    async fn send(
        &self,
        model: &str,
        bearer: &Bearer,
        body: &mut Value,
        deadline: Instant,
        attempt: &mut u8,
        on_delta: &mut (dyn for<'a> FnMut(StreamDelta<'a>) + Send),
    ) -> Result<Option<ChatResponse>, BoxError> {
        let token = Some(bearer.token.as_str());
        let url = format!("{}/responses", self.session.api_base());
        // `bearer_auth` marks the header sensitive, so no HTTP trace prints it.
        let sent = self
            .responses
            .client
            .post(&url)
            .bearer_auth(&bearer.token)
            .json(&*body)
            .send()
            .await;
        let response = match sent {
            Ok(response) => response,
            Err(error) => {
                transport_error::wait_before_resend(
                    PROVIDER_NAME,
                    "request",
                    error,
                    attempt,
                    token,
                    on_delta,
                )
                .await?;
                return Ok(None);
            }
        };
        let status = response.status();
        let request_id = wire::request_id(response.headers());
        let retry_after =
            OpenAiCompatibleAdapter::retry_after_header(response.headers().get(RETRY_AFTER));
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            // Some accounts can't have reasoning summaries. The request goes
            // again without them, once: the strip removes what this reads.
            if status.as_u16() == 400
                && has_reasoning_summary(body)
                && is_reasoning_summary_rejection(&text)
            {
                strip_reasoning_summary(body);
                return Ok(None);
            }
            let refusal =
                Refusal::from_http(status.as_u16(), &text, request_id.as_deref(), &bearer.token);
            self.after_refusal(refusal, bearer, retry_after, attempt, on_delta)
                .await?;
            return Ok(None);
        }

        let mut state = self
            .responses
            .read_responses_stream(response, model, token, deadline, on_delta)
            .await?;
        if let Some(error) = state.error.take() {
            let code = state
                .error_code
                .as_deref()
                .and_then(plain_word)
                // An event with no code of its own reports its type here.
                .filter(|code| *code != "error");
            let detail = scrubbed(&error, &bearer.token);
            let refusal = Refusal::new(
                None,
                code,
                None,
                code.and_then(|code| detail.strip_prefix(code)?.strip_prefix(": "))
                    .unwrap_or(&detail),
                request_id.as_deref(),
            );
            // Output the person has seen is never generated a second time.
            if refusal != Refusal::Limit && state.has_model_output() {
                return Err(crate::llm::IncompleteReply::new(
                    PROVIDER_NAME,
                    refusal.text().trim_end_matches('.'),
                    state.content,
                )
                .into());
            }
            self.after_refusal(refusal, bearer, retry_after, attempt, on_delta)
                .await?;
            return Ok(None);
        }
        if !state.terminal {
            return Err(crate::llm::IncompleteReply::new(
                PROVIDER_NAME,
                "stream ended before its terminal response",
                state.content,
            )
            .into());
        }
        finalize_chat_response(
            PROVIDER_NAME,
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
        )
        .map(Some)
    }

    /// End the request, or wait out a refusal that says it is temporary.
    async fn after_refusal(
        &self,
        refusal: Refusal,
        bearer: &Bearer,
        retry_after: Option<Duration>,
        attempt: &mut u8,
        on_delta: &mut (dyn for<'a> FnMut(StreamDelta<'a>) + Send),
    ) -> Result<(), BoxError> {
        match refusal {
            Refusal::Limit => {
                if let Some(run) = &self.run {
                    run.limit_reached.store(true, Ordering::Relaxed);
                }
                Err(LimitReached.into())
            }
            Refusal::Unauthorized(text) => {
                // Only a refused renewal confirms that the sign-in is over.
                self.session
                    .check_refused(bearer)
                    .await
                    .map_err(session_stopped)?;
                Err(stopped(&format!("{text} GlassWork did not retry.")))
            }
            Refusal::Other(text) => Err(stopped(&format!("{text} GlassWork did not retry."))),
            Refusal::Unavailable(text) => {
                let delay = OpenAiCompatibleAdapter::retry_delay(*attempt, retry_after, None);
                let Some(delay) = delay.ok().filter(|_| *attempt + 1 < MAX_CHAT_ATTEMPTS) else {
                    return Err(stopped(&format!(
                        "{text} GlassWork stopped after {} of {MAX_CHAT_ATTEMPTS} tries. Your sign-in is unchanged: try again later, or choose another model.",
                        *attempt + 1
                    )));
                };
                on_delta(StreamDelta::ProviderRetry(&format!(
                    "ChatGPT plan use is unavailable right now. Waiting {} seconds before try {} of {MAX_CHAT_ATTEMPTS}. Stop remains available.",
                    delay.as_secs(),
                    *attempt + 2,
                )));
                sleep(delay).await;
                *attempt += 1;
                Ok(())
            }
        }
    }
}

/// A finished decision the run must not follow with another request.
fn stopped(text: &str) -> BoxError {
    ProviderRetryStopped::verbatim(text).into()
}

fn session_stopped(error: SessionError) -> BoxError {
    stopped(&error.to_string())
}

#[cfg(test)]
mod tests;
