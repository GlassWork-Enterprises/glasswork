use super::*;
use serde_json::{json, Value};

fn target(provider: &str) -> &str {
    match provider {
        "openai" => "gpt-6-astra",
        "anthropic" => "claude-sonnet-4-6",
        "kimi" => "kimi-k2",
        _ => "fixture-model",
    }
}

fn http_response(media: &str, data: &str) -> Vec<u8> {
    test_http::response("200 OK", &[("Content-Type", media)], data.as_bytes())
}

async fn streamed(provider: &str, events: &[Value]) -> Result<ChatResponse, String> {
    let data: String = events.iter().map(|x| format!("data: {x}\n\n")).collect();
    let (addr, _requests) = test_http::serve(vec![http_response("text/event-stream", &data)]);
    let url = format!("http://{addr}");
    LlmManager::new()
        .chat_streamed(
            ModelTarget::new(provider, target(provider), Some("test-key"), Some(&url)),
            vec![Message::user("Say hello.")],
            None,
            &mut |_| {},
        )
        .await
        .map_err(|e| e.to_string())
}

fn expect_incomplete(response: Result<ChatResponse, String>) {
    assert!(
        response.as_ref().map_or(true, |v| v.output_limit_reached),
        "partial response returned as ordinary success: {response:?}"
    );
}

#[tokio::test]
async fn chat_eof_after_text() {
    expect_incomplete(
        streamed(
            "custom",
            &[json!({"choices":[{"delta":{"content":"Part"}}]})],
        )
        .await,
    );
}

#[tokio::test]
async fn anthropic_eof_after_text() {
    expect_incomplete(streamed("anthropic", &[json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Part"}})]).await);
}

#[tokio::test]
async fn responses_eof_after_text() {
    expect_incomplete(
        streamed(
            "openai",
            &[json!({"type":"response.output_text.delta","delta":"Part"})],
        )
        .await,
    );
}

#[tokio::test]
async fn chat_filtered_partial() {
    expect_incomplete(
        streamed(
            "custom",
            &[json!({"choices":[{"delta":{"content":"Part"},"finish_reason":"content_filter"}]})],
        )
        .await,
    );
}

#[tokio::test]
async fn responses_filtered_partial() {
    expect_incomplete(streamed("openai", &[
        json!({"type":"response.output_text.delta","delta":"Part"}),
        json!({"type":"response.incomplete","response":{"status":"incomplete","incomplete_details":{"reason":"content_filter"}}})
    ]).await);
}

#[tokio::test]
async fn known_limits_and_ordinary_stops() {
    for (provider, ordinary, limited) in [
        (
            "custom",
            vec![json!({"choices":[{"delta":{"content":"Part"},"finish_reason":"stop"}]})],
            vec![json!({"choices":[{"delta":{"content":"Part"},"finish_reason":"length"}]})],
        ),
        (
            "anthropic",
            vec![
                json!({"type":"content_block_delta","delta":{"text":"Part"}}),
                json!({"type":"message_delta","delta":{"stop_reason":"end_turn"}}),
                json!({"type":"message_stop"}),
            ],
            vec![
                json!({"type":"content_block_delta","delta":{"text":"Part"}}),
                json!({"type":"message_delta","delta":{"stop_reason":"max_tokens"}}),
                json!({"type":"message_stop"}),
            ],
        ),
        (
            "openai",
            vec![
                json!({"type":"response.output_text.delta","delta":"Part"}),
                json!({"type":"response.completed","response":{"status":"completed"}}),
            ],
            vec![
                json!({"type":"response.output_text.delta","delta":"Part"}),
                json!({"type":"response.incomplete","response":{"status":"incomplete","incomplete_details":{"reason":"max_output_tokens"}}}),
            ],
        ),
    ] {
        let complete = streamed(provider, &ordinary).await.unwrap();
        assert_eq!(complete.content, "Part");
        assert!(!complete.output_limit_reached, "{provider}");
        assert!(
            streamed(provider, &limited)
                .await
                .unwrap()
                .output_limit_reached,
            "{provider}"
        );
    }
}

/// A tool finish authorizes a tool round, never publication of its preamble.
/// Exercise the buffered and streamed protocol paths against the same cases.
async fn check_tool_finish(provider: &str, plain: Value, events: Vec<Value>, valid: bool) {
    for streaming in [false, true] {
        let body = if streaming {
            let data: String = events
                .iter()
                .map(|event| format!("data: {event}\n\n"))
                .collect();
            http_response("text/event-stream", &data)
        } else {
            http_response("application/json", &plain.to_string())
        };
        let (address, _requests) = test_http::serve(vec![body]);
        let url = format!("http://{address}");
        let llm = LlmManager::new();
        let messages = vec![Message::user("Check this.")];
        let response = if streaming {
            llm.chat_streamed(
                ModelTarget::new(provider, target(provider), Some("test-key"), Some(&url)),
                messages,
                None,
                &mut |_| {},
            )
            .await
        } else {
            llm.chat(
                provider,
                target(provider),
                Some("test-key"),
                Some(&url),
                messages,
                None,
            )
            .await
        };
        if valid {
            let calls = response.unwrap().tool_calls.unwrap();
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0].function.name, "lookup");
        } else {
            let error = response.expect_err("a tool preamble must not finish the task");
            let incomplete = error
                .downcast_ref::<IncompleteReply>()
                .expect("expected incomplete handoff");
            assert_eq!(incomplete.partial, "I will check.");
        }
    }
}

#[tokio::test]
async fn chat_tool_finish_requires_a_complete_call_batch() {
    let named = json!({"id":"one","type":"function","function":{"name":"lookup","arguments":"{}"}});
    let unnamed = json!({"id":"two","type":"function","function":{"name":"","arguments":"{}"}});
    for (reason, calls, valid) in [
        ("tool_calls", vec![], false),
        ("function_call", vec![], false),
        ("tool_calls", vec![named.clone(), unnamed], false),
        ("tool_calls", vec![named], true),
    ] {
        let message = json!({"content":"I will check.","tool_calls":calls});
        check_tool_finish(
            "custom",
            json!({"model":"fixture","choices":[{"message":message,"finish_reason":reason}]}),
            vec![json!({"choices":[{"delta":message,"finish_reason":reason}]})],
            valid,
        )
        .await;
    }
}

#[tokio::test]
async fn anthropic_tool_stop_requires_a_complete_call_batch() {
    let named = json!({"type":"tool_use","id":"one","name":"lookup","input":{}});
    let unidentifiable = json!({"type":"tool_use","id":"","name":"lookup","input":{}});
    for (calls, valid) in [
        (vec![], false),
        (vec![named.clone(), unidentifiable], false),
        (vec![named], true),
    ] {
        let mut content = vec![json!({"type":"text","text":"I will check."})];
        content.extend(calls.iter().cloned());
        let mut events = vec![
            json!({"type":"content_block_delta","delta":{"type":"text_delta","text":"I will check."}}),
        ];
        events.extend(
            calls
                .iter()
                .map(|call| json!({"type":"content_block_start","content_block":call})),
        );
        events.push(json!({"type":"message_delta","delta":{"stop_reason":"tool_use"}}));
        events.push(json!({"type":"message_stop"}));
        check_tool_finish("anthropic",
            json!({"model":"fixture","stop_reason":"tool_use","content":content,"usage":{"input_tokens":1,"output_tokens":1}}),
            events, valid,
        ).await;
    }
}

async fn ollama_request(history: Vec<Message>) -> Value {
    let raw = json!({"model":"fixture-model", "message":{"role":"assistant","content":"ok"}, "done":true,"done_reason":"stop"});
    let (addr, requests) =
        test_http::serve(vec![http_response("application/json", &raw.to_string())]);
    let url = format!("http://{addr}");
    let answer = LlmManager::new()
        .chat("ollama", "fixture-model", None, Some(&url), history, None)
        .await
        .unwrap();
    assert_eq!(answer.content, "ok");
    let request = requests.recv().unwrap();
    serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap()
}

#[tokio::test]
async fn native_ollama_wait_is_visible_and_an_unfinished_reply_retains_its_draft() {
    let raw = json!({"model":"fixture-model","message":{"role":"assistant","content":"Draft"},"done":false});
    let (addr, _requests) =
        test_http::serve(vec![http_response("application/json", &raw.to_string())]);
    let url = format!("http://{addr}");
    let mut waiting = false;
    let error = LlmManager::new()
        .chat_streamed(
            ModelTarget::new("ollama", "fixture-model", None, Some(&url)),
            vec![Message::user("Question")],
            None,
            &mut |delta| {
                if let StreamDelta::Progress(text) = delta {
                    waiting |= text.contains("Waiting for Ollama");
                }
            },
        )
        .await
        .unwrap_err();
    assert!(waiting);
    assert_eq!(
        error.downcast_ref::<IncompleteReply>().unwrap().partial,
        "Draft"
    );
}

fn history() -> Vec<Message> {
    let call = |name: &str, id: &str| ToolCall {
        id: id.into(),
        function: ToolCallFunction {
            name: name.into(),
            arguments: format!(r#"{{"source":"{name}"}}"#),
        },
    };
    vec![
        Message::user("Read the temperature and humidity."),
        Message::assistant_with_tool_calls("", vec![call("temp", "A"), call("humidity", "B")]),
        Message::tool_result_with_name("A", "temp", "21 C"),
        Message::tool_result_with_name("B", "humidity", "50 percent"),
        Message::assistant_with_tool_calls("", vec![call("dew_point", "A")]),
        Message::tool_result("A", "10 C"),
    ]
}

#[tokio::test]
async fn ollama_named_parallel_and_reused_history() {
    let body = ollama_request(history()).await;
    let messages = body["messages"].as_array().unwrap();
    let names: Vec<_> = [1, 4]
        .iter()
        .flat_map(|i| {
            messages[*i]["tool_calls"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|c| c["function"]["name"].as_str())
        })
        .collect();
    assert_eq!(
        messages[1]["tool_calls"][1]["function"]["arguments"],
        json!({"source":"humidity"})
    );
    assert_eq!(
        messages[4]["tool_calls"][0]["function"]["arguments"],
        json!({"source":"dew_point"})
    );
    assert_eq!(messages[1]["tool_calls"][1]["function"]["index"], 1);
    let owners: Vec<_> = [2, 3, 5]
        .iter()
        .map(|i| messages[*i]["tool_name"].as_str())
        .collect();
    assert_eq!(
        (names, owners),
        (
            vec![Some("temp"), Some("humidity"), Some("dew_point")],
            vec![Some("temp"), Some("humidity"), Some("dew_point")]
        ),
        "native request: {messages:?}"
    );
}

#[tokio::test]
async fn ollama_preserves_malformed_and_double_encoded_history_for_correction() {
    let mut messages = history();
    let calls = messages[1].tool_calls.as_mut().unwrap();
    calls[0].function.arguments = "{broken".into();
    calls[1].function.arguments = serde_json::to_string(r#"{"scale":"percent"}"#).unwrap();
    let body = ollama_request(messages).await;
    let replay = &body["messages"][1];
    assert!(replay["content"].as_str().unwrap().contains("{broken"));
    assert_eq!(replay["tool_calls"][0]["function"]["arguments"], json!({}));
    assert_eq!(
        replay["tool_calls"][1]["function"]["arguments"],
        json!({"scale":"percent"})
    );
    assert_eq!(body["messages"][2]["tool_name"], "temp");
}

#[tokio::test]
async fn provider_errors_and_refusals_do_not_promote_partial_content() {
    let text = json!({"choices":[{"delta":{"content":"draft"}}]});
    let cases = [
        (
            "custom",
            vec![
                text,
                json!({"error":{"message":"test interruption"}}),
                json!({"choices":[{"delta":{}, "finish_reason":"stop"}]}),
            ],
        ),
        (
            "custom",
            vec![json!({"choices":[{"delta":{"refusal":"declined"},"finish_reason":"stop"}]})],
        ),
        (
            "anthropic",
            vec![
                json!({"type":"message_delta","delta":{"stop_reason":"refusal"}}),
                json!({"type":"message_stop"}),
            ],
        ),
        (
            "openai",
            vec![
                json!({"type":"response.refusal.delta","delta":"declined"}),
                json!({"type":"response.completed","response":{"status":"completed"}}),
            ],
        ),
        (
            "openai",
            vec![
                json!({"type":"response.output_text.delta","delta":"draft"}),
                json!({"type":"response.incomplete"}),
            ],
        ),
    ];
    for (provider, events) in cases {
        let error = streamed(provider, &events).await.unwrap_err();
        assert!(error.contains("incomplete"), "{provider}: {error}");
    }
}

#[tokio::test]
async fn partial_eof_must_not_finish_chat_run() {
    use crate::agent::simple_loop::{RunOutcome, SimpleLoop};
    use crate::agent::{AgentConfig, AgentRunProfile};

    for (provider, event) in [
        (
            "custom",
            json!({"choices":[{"delta":{"content":"The answer is par"}}]}),
        ),
        (
            "anthropic",
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"The answer is par"}}),
        ),
        (
            "openai",
            json!({"type":"response.output_text.delta","delta":"The answer is par"}),
        ),
    ] {
        let data = format!("data: {event}\n\n");
        let (addr, requests) = test_http::serve(vec![http_response("text/event-stream", &data)]);
        let config = AgentConfig {
            model: target(provider).into(),
            provider_type: provider.into(),
            base_url: Some(format!("http://{addr}")),
            api_key: Some("test-key".into()),
            max_iterations: 1,
            ..AgentConfig::default()
        };
        let mut agent = SimpleLoop::builder_for_test()
            .llm(std::sync::Arc::new(LlmManager::new()))
            .config(config)
            .tools(vec![])
            .profile(AgentRunProfile::Chat)
            .session_id(format!("partial-{provider}"))
            .office_render_available(false)
            .build()
            .unwrap();
        let outcome = agent.run("Please greet me".into()).await;
        eprintln!("EOF partial from {provider}: {outcome:?}");
        assert_eq!(requests.try_iter().count(), 1);
        let RunOutcome::Failed { message } = outcome else {
            panic!("unexpected terminal outcome: {outcome:?}");
        };
        assert!(
            message.contains("incomplete") && message.contains("The answer is par"),
            "{message}"
        );
        assert!(agent.history().iter().any(|m| m.content == message));
    }
}
