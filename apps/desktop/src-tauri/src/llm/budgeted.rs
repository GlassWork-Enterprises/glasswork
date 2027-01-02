//! Product spending boundary shared by main inference and compaction.
//! Unbounded/unknown transports fail closed; optional caps never change the
//! selected dollar amount or borrow the evaluation ledger's daily allowance.
use super::spending_tariff::nano_per_token;
use super::{
    ChatClient, ChatResponse, LlmManager, Message, ModelTarget, StreamDelta, ToolDefinition,
};
use crate::spending::{SpendingDenied, SpendingReservation, SpendingScope, TokenTariff};
use serde_json::{json, Value};
type Error = Box<dyn std::error::Error + Send + Sync>;
fn denied(message: &str) -> Error {
    Box::new(SpendingDenied(message.into()))
}

pub(crate) struct BudgetedChatClient {
    adapter: super::openai_compat::OpenAiCompatibleAdapter,
    scope: SpendingScope,
}
impl BudgetedChatClient {
    pub(crate) fn new(manager: &LlmManager, scope: SpendingScope) -> Self {
        let mut adapter = manager.openai_compat["openai"].clone();
        adapter.client = super::transport_error::budgeted_chat_client();
        Self { adapter, scope }
    }
    fn adapter_for(
        &self,
        target: ModelTarget<'_>,
    ) -> super::openai_compat::OpenAiCompatibleAdapter {
        let mut adapter = self.adapter.clone();
        adapter.effort = target.accepted_effort();
        adapter
    }
    pub(crate) fn validate_target(&self, target: ModelTarget<'_>) -> Result<(), Error> {
        if target.provider == "ollama" {
            return Err(denied("Ollama spending cannot be established from its provider name or endpoint: even a loopback daemon can forward to cloud models. This bounded task was not started. Use an independently verified on-device transport or a supported priced model; changing this conversation's allowance does not reset prior spending."));
        }
        if target.provider == crate::chatgpt::PROVIDER_ID {
            return Err(denied("A ChatGPT plan has no price per request and takes no limit on the length of an answer, so GlassWork can't hold this conversation to a spending limit on it. No request was sent. Choose a model with an API key that supports spending limits in Settings > Models, or deliberately start a new conversation without a dollar allowance."));
        }
        if target.provider != "openai" {
            return Err(denied("This provider has no verified bounded spending transport. No request was sent. Select a model with a verified bounded transport in Settings > Models, or deliberately start a new conversation without a dollar allowance. This conversation retains its original allowance."));
        }
        let origin = target.base_url.unwrap_or("https://api.openai.com/v1");
        validate_origin(&self.scope, &format!("{origin}/responses"))?;
        tariff(target.model, &self.scope)?;
        Ok(())
    }
}
#[async_trait::async_trait]
impl ChatClient for BudgetedChatClient {
    async fn chat(
        &self,
        target: ModelTarget<'_>,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
    ) -> Result<ChatResponse, Error> {
        self.validate_target(target)?;
        self.adapter_for(target)
            .chat_responses_budgeted(
                target.model,
                target.api_key,
                target.base_url,
                super::redact::redact_messages(messages),
                tools,
                Some(&self.scope),
            )
            .await
    }
    async fn chat_streamed(
        &self,
        target: ModelTarget<'_>,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
        on_delta: &mut (dyn for<'a> FnMut(StreamDelta<'a>) + Send),
    ) -> Result<ChatResponse, Error> {
        self.validate_target(target)?;
        self.adapter_for(target)
            .chat_streamed_responses_budgeted(
                target.model,
                target.api_key,
                target.base_url,
                super::redact::redact_messages(messages),
                tools,
                on_delta,
                Some(&self.scope),
            )
            .await
    }
}
fn validate_origin(scope: &SpendingScope, url: &str) -> Result<(), Error> {
    #[cfg(test)]
    if let Some(origin) = scope.test_origin.as_deref() {
        if url == format!("{origin}/responses") && origin.starts_with("http://127.0.0.1:") {
            return Ok(());
        }
    }
    let _ = scope;
    if url != "https://api.openai.com/v1/responses" {
        return Err(denied("Spending limits require the verified standard provider endpoint; overrides and redirects are not authorized by this tariff."));
    }
    Ok(())
}
/// Unknown or expired rates never become zero. See spending_tariff for
/// verification sources and exact Standard pricing admission.
fn tariff(model: &str, _scope: &SpendingScope) -> Result<super::spending_tariff::Tariff, Error> {
    let today = chrono::Utc::now()
        .format("%Y%m%d")
        .to_string()
        .parse::<u32>()?;
    #[cfg(test)]
    let today = _scope.test_today.unwrap_or(today);
    let tariff = super::spending_tariff::verified(model, today).map_err(denied)?;
    let (input, output) = crate::agent::model_registry::known_costs("openai", model)
        .ok_or_else(|| denied("Model catalog has no price for this budgeted model."))?;
    if (nano_per_token(input), nano_per_token(output)) != (tariff.base_input, tariff.base_output) {
        return Err(denied(
            "Model catalog and verified tariff disagree; refresh pricing before generation.",
        ));
    }
    Ok(tariff)
}
pub(crate) async fn prepare_attempt(
    scope: Option<&SpendingScope>,
    client: &reqwest::Client,
    key: Option<&str>,
    url: &str,
    body: &mut Value,
) -> Result<Option<SpendingReservation>, Error> {
    let Some(scope) = scope else {
        return Ok(None);
    };
    validate_origin(scope, url)?;
    let tariff = tariff(body["model"].as_str().unwrap_or(""), scope)?;
    tariff.prepare(body).map_err(denied)?;
    let input=super::request_tokens::count_responses_input(client,key,url,body).await.map_err(|_|denied("Exact input-token preflight failed; no generation request sent and no local estimate substituted."))?;
    let requested = body["max_output_tokens"]
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| denied("Missing enforced output-token cap."))?;
    let requested = tariff.output_cap(input, requested).map_err(denied)?;
    let (input_nano, output_nano) = tariff.rates(input);
    let permit = scope
        .reserve(
            input,
            requested,
            TokenTariff {
                input_nano,
                output_nano,
            },
            16,
        )
        .map_err(crate::spending::enforcement_error)?;
    body["max_output_tokens"] = json!(permit.output_cap);
    Ok(Some(permit))
}

#[cfg(test)]
mod tests {
    use super::super::test_http::{response, serve};
    use super::*;
    fn json_response(value: Value) -> Vec<u8> {
        response(
            "200 OK",
            &[("Content-Type", "application/json")],
            value.to_string().as_bytes(),
        )
    }
    fn answer(input: u32, output: u32) -> Value {
        json!({"id":"synthetic","model":"gpt-5.4-mini","status":"completed","output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Synthetic answer."}]}],"usage":{"input_tokens":input,"output_tokens":output,"total_tokens":input+output}})
    }
    fn fixture(
        origin: String,
        limit: f64,
    ) -> (tempfile::TempDir, SpendingScope, BudgetedChatClient) {
        let dir = tempfile::tempdir().unwrap();
        let mut scope =
            SpendingScope::open(dir.path().join("spend.db"), "fixture".into(), limit).unwrap();
        scope.test_origin = Some(origin);
        // Wire/settlement fixtures test the verified tariff, not today's
        // wall clock. Expiration is tested separately and stays fail-closed.
        scope.test_today = Some(crate::llm::spending_tariff::verified_day());
        let client = BudgetedChatClient::new(&LlmManager::new(), scope.clone());
        (dir, scope, client)
    }
    #[tokio::test]
    async fn expired_tariff_refuses_before_contacting_the_fixture_server() {
        let (_dir, mut scope, _) = fixture("http://127.0.0.1:1/v1".into(), 3.0);
        // Every verified price lapses.
        scope.test_today = Some(99991231);
        let client = BudgetedChatClient::new(&LlmManager::new(), scope);
        let error = client
            .chat(
                ModelTarget::new(
                    "openai",
                    "gpt-5.6-sol",
                    Some("synthetic-key"),
                    Some("http://127.0.0.1:1/v1"),
                ),
                vec![Message::user("No network request should be attempted")],
                None,
            )
            .await
            .unwrap_err();
        assert!(
            error
                .downcast_ref::<SpendingDenied>()
                .is_some_and(|denial| denial.0.contains("needs refresh")),
            "{error}"
        );
    }

    #[tokio::test]
    async fn sol_wire_context_boundary_uses_full_request_rates_cache_policy_and_settlement() {
        for (input, expected_cap, input_rate, output_rate, expected_settled) in [
            (272000_u32, 32768_u32, 5000_i64, 30000_i64, 1360480000_i64),
            (272001_u32, 6222_u32, 10000_i64, 45000_i64, 2720730000_i64),
        ] {
            let mut result = answer(input, 16);
            result["model"] = json!("gpt-5.6-sol");
            let (address, requests) = serve(vec![
                json_response(json!({"input_tokens":input})),
                json_response(result),
            ]);
            let origin = format!("http://{address}/v1");
            let (dir, scope, client) = fixture(origin.clone(), 3.0);
            let result = client
                .chat(
                    ModelTarget::new(
                        "openai",
                        "gpt-5.6-sol",
                        Some("synthetic-key"),
                        Some(&origin),
                    ),
                    vec![Message::user("Synthetic input counter boundary")],
                    None,
                )
                .await
                .unwrap();
            assert_eq!(result.content, "Synthetic answer.");
            let calls = requests.try_iter().collect::<Vec<_>>();
            assert_eq!(calls.len(), 2);
            assert!(calls[0].starts_with("POST /v1/responses/input_tokens "));
            assert!(calls[1].starts_with("POST /v1/responses "));
            let body: Value =
                serde_json::from_str(calls[1].split("\r\n\r\n").nth(1).unwrap()).unwrap();
            assert_eq!(body["prompt_cache_options"], json!({"mode":"explicit"}));
            assert_eq!(body["service_tier"], "default");
            assert_eq!(body["max_output_tokens"], expected_cap);
            assert_eq!(body["model"], "gpt-5.6-sol");
            let db = rusqlite::Connection::open(dir.path().join("spend.db")).unwrap();
            let receipt:(i64,i64,i64,i64,i64)=db.query_row("SELECT input_tokens,output_cap,input_rate,output_rate,actual_nano FROM spending_reservations",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).unwrap();
            assert_eq!(
                receipt,
                (
                    i64::from(input),
                    i64::from(expected_cap),
                    input_rate,
                    output_rate,
                    expected_settled
                )
            );
            let snapshot = scope.snapshot().unwrap();
            assert_eq!(snapshot.settled_nano, expected_settled);
            assert_eq!(snapshot.reserved_nano, 0);
            assert!(!snapshot.blocked);
            println!(
                "SOL_TARIFF_WIRE_RESULT {}",
                json!({"input_tokens":input,"output_cap":expected_cap,"input_rate_nano":input_rate,"output_rate_nano":output_rate,"settled_nano":expected_settled,"pending_nano":snapshot.reserved_nano,"cache":"explicit_without_breakpoints","passed":true})
            );
        }
    }
    #[tokio::test]
    async fn refreshed_tariff_preserves_the_existing_balance() {
        use crate::llm::Usage;

        let (address, requests) = serve(vec![
            json_response(json!({"input_tokens":100})),
            json_response({
                let mut result = answer(100, 16);
                result["model"] = json!("gpt-5.6-sol");
                result
            }),
        ]);
        let origin = format!("http://{address}/v1");
        let (_dir, scope, client) = fixture(origin.clone(), 3.0);
        let old_tariff = TokenTariff {
            input_nano: 4_000,
            output_nano: 20_000,
        };
        let prior = scope.reserve(100, 100, old_tariff, 16).unwrap();
        prior
            .settle(Some(&Usage {
                prompt_tokens: 100,
                completion_tokens: 16,
                total_tokens: 116,
                cached_prompt_tokens: None,
                cache_write_prompt_tokens: None,
            }))
            .unwrap();
        let _uncertain = scope.reserve(100, 100, old_tariff, 16).unwrap();

        let before = scope.snapshot().unwrap();
        assert_eq!(before.settled_nano, 720_000);
        assert_eq!(before.reserved_nano, 2_400_000);
        client
            .chat(
                ModelTarget::new(
                    "openai",
                    "gpt-5.6-sol",
                    Some("synthetic-key"),
                    Some(&origin),
                ),
                vec![Message::user("Continue at the current verified tariff")],
                None,
            )
            .await
            .unwrap();

        let after = scope.snapshot().unwrap();
        assert_eq!(after.limit_nano, before.limit_nano);
        assert_eq!(after.reserved_nano, before.reserved_nano);
        assert_eq!(after.settled_nano, before.settled_nano + 980_000);
        assert_eq!(requests.try_iter().count(), 2);
    }

    #[tokio::test]
    async fn bounded_wire_request_counts_exact_input_caps_output_and_settles() {
        let (address, requests) = serve(vec![
            json_response(json!({"input_tokens":10})),
            json_response(answer(10, 16)),
        ]);
        let origin = format!("http://{address}/v1");
        let (_dir, scope, client) = fixture(origin.clone(), 0.000_097_5);
        let result = client
            .chat(
                ModelTarget::new(
                    "openai",
                    "gpt-5.4-mini",
                    Some("synthetic-key"),
                    Some(&origin),
                ),
                vec![Message::user("Synthetic text")],
                None,
            )
            .await
            .unwrap();
        assert_eq!(result.content, "Synthetic answer.");
        let calls = requests.try_iter().collect::<Vec<_>>();
        assert_eq!(calls.len(), 2);
        assert!(calls[0].starts_with("POST /v1/responses/input_tokens "));
        let body: Value = serde_json::from_str(calls[1].split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(body["max_output_tokens"], 20);
        assert_eq!(body["service_tier"], "default");
        assert_eq!(body["reasoning"]["effort"], "medium");
        assert_eq!(scope.snapshot().unwrap().settled_nano, 79_500);
    }
    #[tokio::test]
    async fn cannot_afford_generation_sends_only_free_preflight_and_does_not_fallback() {
        let (address, requests) = serve(vec![json_response(json!({"input_tokens":1000}))]);
        let origin = format!("http://{address}/v1");
        let (_d, scope, client) = fixture(origin.clone(), 0.000001);
        let error = client
            .chat(
                ModelTarget::new(
                    "openai",
                    "gpt-5.4-mini",
                    Some("synthetic-key"),
                    Some(&origin),
                ),
                vec![Message::user("Synthetic")],
                None,
            )
            .await
            .unwrap_err();
        assert!(error.downcast_ref::<SpendingDenied>().is_some());
        assert_eq!(requests.try_iter().count(), 1);
        assert_eq!(scope.snapshot().unwrap().reserved_nano, 0);
    }
    #[test]
    fn configured_and_local_routes_have_explicit_compatibility_decisions() {
        let (_d, scope, client) = fixture("http://127.0.0.1:9/v1".into(), 1.0);
        for (provider, model, origin, expected) in [
            (
                "openai",
                "gpt-5.6-sol-pro",
                "http://127.0.0.1:9/v1",
                "no verified strict spending tariff",
            ),
            (
                "kimi",
                "kimi-k2.6",
                "https://api.moonshot.ai/v1",
                "no verified bounded spending transport",
            ),
            (
                "ollama",
                "local-model",
                "http://127.0.0.1:11434",
                "even a loopback daemon",
            ),
            (
                "ollama",
                "model:cloud",
                "http://127.0.0.1:11434",
                "even a loopback daemon",
            ),
            (
                "ollama",
                "model",
                "https://ollama.com",
                "even a loopback daemon",
            ),
            (
                "ollama",
                "model",
                "http://192.0.2.1:11434",
                "even a loopback daemon",
            ),
            (
                "openai",
                "gpt-4o",
                "http://127.0.0.1:9/v1",
                "no verified strict spending tariff",
            ),
            (
                "openai",
                "gpt-5.4-mini-2026-03-17",
                "http://127.0.0.1:9/v1",
                "no verified strict spending tariff",
            ),
        ] {
            let error = client
                .validate_target(ModelTarget::new(provider, model, None, Some(origin)))
                .unwrap_err();
            assert!(error.downcast_ref::<SpendingDenied>().is_some());
            assert!(
                error.to_string().contains(expected),
                "{provider}/{model}: {error}"
            );
        }
        assert_eq!(scope.snapshot().unwrap().reserved_nano, 0);
        assert!(client
            .validate_target(ModelTarget::new(
                "openai",
                "gpt-5.4-mini",
                None,
                Some("http://127.0.0.1:9/v1")
            ))
            .is_ok());
    }
    #[tokio::test]
    async fn unknown_provider_price_or_endpoint_sends_nothing() {
        let (_d, _s, client) = fixture("http://127.0.0.1:9/v1".into(), 1.0);
        for (provider, model, url) in [
            ("custom", "gpt-5.4-mini", "http://127.0.0.1:9/v1"),
            ("openai", "unknown-model", "http://127.0.0.1:9/v1"),
            ("openai", "gpt-5.4-mini", "http://127.0.0.1:8/v1"),
        ] {
            let error = client
                .chat(
                    ModelTarget::new(provider, model, Some("synthetic-key"), Some(url)),
                    vec![Message::user("Synthetic")],
                    None,
                )
                .await
                .unwrap_err();
            assert!(error.downcast_ref::<SpendingDenied>().is_some());
        }
    }
    #[tokio::test]
    async fn adapter_retry_cannot_reuse_a_reservation_or_overdraw() {
        let (address, requests) = serve(vec![
            json_response(json!({"input_tokens":10})),
            response(
                "429 Too Many Requests",
                &[("Retry-After", "0")],
                br#"{"error":{"message":"rate limit"}}"#,
            ),
            json_response(json!({"input_tokens":10})),
        ]);
        let origin = format!("http://{address}/v1");
        let (_d, scope, client) = fixture(origin.clone(), 0.000_097_5);
        let error = client
            .chat(
                ModelTarget::new(
                    "openai",
                    "gpt-5.4-mini",
                    Some("synthetic-key"),
                    Some(&origin),
                ),
                vec![Message::user("Synthetic")],
                None,
            )
            .await
            .unwrap_err();
        assert!(error.downcast_ref::<SpendingDenied>().is_some());
        assert_eq!(requests.try_iter().count(), 3);
        assert_eq!(scope.snapshot().unwrap().reserved_nano, 97_500);
    }
    #[tokio::test]
    async fn streamed_receipts_settle_but_missing_usage_keeps_the_maximum() {
        for missing in [false, true] {
            let mut final_answer = answer(10, 16);
            if missing {
                final_answer.as_object_mut().unwrap().remove("usage");
            }
            let event = json!({"type":"response.completed","response":final_answer});
            let stream = format!("data: {event}\n\n");
            let (address, requests) = serve(vec![
                json_response(json!({"input_tokens":10})),
                response(
                    "200 OK",
                    &[("Content-Type", "text/event-stream")],
                    stream.as_bytes(),
                ),
            ]);
            let origin = format!("http://{address}/v1");
            let (_d, scope, client) = fixture(origin.clone(), 0.000_097_5);
            let result = client
                .chat_streamed(
                    ModelTarget::new(
                        "openai",
                        "gpt-5.4-mini",
                        Some("synthetic-key"),
                        Some(&origin),
                    ),
                    vec![Message::user("Synthetic")],
                    None,
                    &mut |_| {},
                )
                .await
                .unwrap();
            assert_eq!(result.content, "Synthetic answer.");
            assert_eq!(requests.try_iter().count(), 2);
            let state = scope.snapshot().unwrap();
            assert_eq!(state.settled_nano, if missing { 0 } else { 79_500 });
            assert_eq!(state.reserved_nano, if missing { 97_500 } else { 0 });
        }
    }
    #[tokio::test]
    async fn cancelling_dispatched_generation_keeps_its_reservation() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            super::super::test_http::read_request(&mut socket);
            socket
                .write_all(&json_response(json!({"input_tokens":10})))
                .unwrap();
            drop(socket);
            let (mut socket, _) = listener.accept().unwrap();
            super::super::test_http::read_request(&mut socket);
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"Partial\"}\n\n").unwrap();
            ready_tx.send(()).unwrap();
            socket
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            let _ = socket.read(&mut [0; 1]);
        });
        let origin = format!("http://{address}/v1");
        let (_d, scope, client) = fixture(origin.clone(), 0.000_097_5);
        let task = tokio::spawn(async move {
            client
                .chat_streamed(
                    ModelTarget::new(
                        "openai",
                        "gpt-5.4-mini",
                        Some("synthetic-key"),
                        Some(&origin),
                    ),
                    vec![Message::user("Synthetic")],
                    None,
                    &mut |_| {},
                )
                .await
        });
        tokio::task::spawn_blocking(move || {
            ready_rx
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap()
        })
        .await
        .unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert_eq!(scope.snapshot().unwrap().reserved_nano, 97_500);
        server.join().unwrap();
    }
    #[tokio::test]
    async fn a_proven_connect_failure_releases_only_the_unsent_attempt() {
        let (address, requests) = serve(vec![json_response(json!({"input_tokens":10}))]);
        let origin = format!("http://{address}/v1");
        let (_d, scope, client) = fixture(origin.clone(), 0.000_097_5);
        let result = client
            .chat(
                ModelTarget::new(
                    "openai",
                    "gpt-5.4-mini",
                    Some("synthetic-key"),
                    Some(&origin),
                ),
                vec![Message::user("Synthetic")],
                None,
            )
            .await;
        assert!(result.is_err());
        assert_eq!(requests.try_iter().count(), 1);
        let state = scope.snapshot().unwrap();
        assert_eq!(state.reserved_nano, 0);
        assert_eq!(state.settled_nano, 0);
        assert_eq!(state.remaining_nano(), 97_500);
    }
    #[tokio::test]
    async fn incomplete_usage_receipts_never_release_reserved_output() {
        for usage in [
            json!({"input_tokens":10}),
            json!({"input_tokens":10,"output_tokens":4_294_967_296_u64}),
        ] {
            let mut final_answer = answer(10, 16);
            final_answer["usage"] = usage;
            let (address, _requests) = serve(vec![
                json_response(json!({"input_tokens":10})),
                json_response(final_answer),
            ]);
            let origin = format!("http://{address}/v1");
            let (_d, scope, client) = fixture(origin.clone(), 0.000_097_5);
            client
                .chat(
                    ModelTarget::new(
                        "openai",
                        "gpt-5.4-mini",
                        Some("synthetic-key"),
                        Some(&origin),
                    ),
                    vec![Message::user("Synthetic")],
                    None,
                )
                .await
                .unwrap();
            assert_eq!(scope.snapshot().unwrap().reserved_nano, 97_500);
        }
    }
    #[tokio::test]
    async fn ledger_failure_stops_the_loop_without_a_plain_request_fallback() {
        let (address, requests) = serve(vec![json_response(json!({"input_tokens":10}))]);
        let origin = format!("http://{address}/v1");
        let (dir, _scope, client) = fixture(origin.clone(), 0.000_097_5);
        std::fs::write(dir.path().join("spend.db"), b"Synthetic corrupt ledger").unwrap();
        let mut agent = crate::agent::simple_loop::SimpleLoop::builder_for_test()
            .llm(std::sync::Arc::new(client))
            .config(crate::agent::AgentConfig {
                provider_type: "openai".into(),
                model: "gpt-5.4-mini".into(),
                api_key: Some("synthetic-key".into()),
                base_url: Some(origin),
                ..Default::default()
            })
            .session_id("synthetic-budget-failure".into())
            .build()
            .unwrap();
        let outcome = agent.run("Synthetic request".into()).await;
        assert_eq!(outcome.error_code(), Some("budget_admission_denied"));
        assert!(outcome.message().contains("ledger unavailable"));
        assert_eq!(requests.try_iter().count(), 1);
    }
}
