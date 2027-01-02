//! Plan requests against a fake OpenAI: the exact body, the namespace, the
//! token's life across a run, and what each refusal does.

use super::*;
use crate::agent::config::{AgentConfig, AgentRunProfile};
use crate::agent::simple_loop::{RunLimit, RunOutcome, SimpleLoop};
use crate::chatgpt::fake_openai::{
    json_answer, signed_in, stream_answer, text_answer, FakeOpenAi, Reply, MARK,
};
use crate::chatgpt::PROVIDER_ID;
use crate::llm::{ChatClient, LlmManager, ModelTarget, ToolCall, ToolCallFunction};
use serde_json::json;

const RESPONSES: &str = "/v1/responses";
const MODEL: &str = "gpt-6-sol";

/// A key and an address a run must never use here, whatever it was handed.
fn target() -> ModelTarget<'static> {
    ModelTarget::new(PROVIDER_ID, MODEL, Some("sk-never-send-this-key"), None)
}

fn tool(name: &str) -> ToolDefinition {
    ToolDefinition {
        name: name.into(),
        description: format!("The {name} tool"),
        parameters: json!({"type": "object", "properties": {"path": {"type": "string"}}}),
    }
}

fn refused(status: u16, code: &str) -> Vec<u8> {
    json_answer(
        status,
        &json!({"error": {"code": code, "message": "Please try again in 1s"}}),
    )
}

async fn ask(client: &LlmManager) -> Result<ChatResponse, BoxError> {
    ChatClient::chat(client, target(), vec![Message::user("hello")], None).await
}

fn assert_stopped(error: &BoxError) {
    // Typed, so neither the loop nor the summariser sends another request.
    assert!(error.is::<ProviderRetryStopped>(), "{error:?}");
    assert!(crate::llm::blocks_model_fallback(error.as_ref()));
}

fn agent(client: LlmManager) -> SimpleLoop {
    SimpleLoop::builder_for_test()
        .llm(Arc::new(client))
        .config(AgentConfig {
            model: MODEL.into(),
            provider_type: PROVIDER_ID.into(),
            max_iterations: 3,
            ..AgentConfig::default()
        })
        .tools(vec![])
        .profile(AgentRunProfile::Chat)
        .session_id("chatgpt-plan".to_string())
        .office_render_available(false)
        .build()
        .unwrap()
}

#[tokio::test]
async fn the_request_body_is_exactly_what_the_plan_takes() {
    let (fake, _, session, _) = signed_in().await;
    fake.answer(text_answer("done"));
    let call = |id: &str, name: &str| ToolCall {
        id: id.into(),
        function: ToolCallFunction {
            name: name.into(),
            arguments: "{}".into(),
        },
    };
    let history = vec![
        Message::system("Be brief."),
        Message::user("Read both files."),
        Message::assistant_with_tool_calls("", vec![call("c1", "inspect"), call("c2", "search")])
            .with_reasoning_details(vec![json!({
                "type": "openai_responses_reasoning", "id": "rs", "model": MODEL,
                "summary": [], "encrypted_content": "sealed",
            })]),
        Message::tool_result("c1", "one"),
        Message::tool_result("c2", "two"),
    ];
    let tools = [tool("inspect"), tool("search")];
    let answer = ChatClient::chat(
        &LlmManager::with_chatgpt(session),
        target(),
        history,
        Some(&tools),
    )
    .await
    .unwrap();
    assert_eq!(answer.content, "done");
    assert_eq!(answer.usage.unwrap().total_tokens, 25);

    let function = |name: &str| {
        json!({
            "type": "function", "name": name, "description": format!("The {name} tool"),
            "parameters": {"type": "object", "properties": {"path": {"type": "string"}}},
            "strict": false,
        })
    };
    let bodies = fake.with_requests(RESPONSES, |request| request.json());
    assert_eq!(
        bodies,
        vec![json!({
            "model": MODEL,
            "stream": true,
            "store": false,
            "include": ["reasoning.encrypted_content"],
            "reasoning": {"effort": "medium", "summary": "auto"},
            "tools": [{
                "type": "namespace",
                "name": "glasswork",
                "description": "Tools GlassWork runs on this computer for the person you are helping.",
                "tools": [function("inspect"), function("search")],
            }],
            "input": [
                {"role": "developer", "content": "Be brief."},
                {"role": "user", "content": "Read both files."},
                {"type": "reasoning", "id": "rs", "summary": [], "encrypted_content": "sealed"},
                {"type": "function_call", "call_id": "c1", "name": "inspect", "arguments": "{}", "namespace": "glasswork"},
                {"type": "function_call", "call_id": "c2", "name": "search", "arguments": "{}", "namespace": "glasswork"},
                {"type": "function_call_output", "call_id": "c1", "output": "one"},
                {"type": "function_call_output", "call_id": "c2", "output": "two"},
            ],
        })]
    );
    for field in wire::REFUSED_FIELDS {
        assert!(bodies[0].get(field).is_none(), "{field} is refused");
    }
}

/// The key route's body is untouched: flat tools, an output cap, no
/// namespace, and a plain request where the app asks for a plain reply.
#[tokio::test]
async fn the_openai_key_route_sends_the_same_bytes_as_before() {
    let raw = crate::llm::test_http::response(
        "200 OK",
        &[("Content-Type", "application/json")],
        br#"{"model":"gpt-6-sol","status":"completed","output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"ok"}]}]}"#,
    );
    let (address, requests) = crate::llm::test_http::serve(vec![raw]);
    let base = format!("http://{address}/v1");
    let history = vec![
        Message::user("hello"),
        Message::assistant_with_tool_calls(
            "",
            vec![ToolCall {
                id: "c1".into(),
                function: ToolCallFunction {
                    name: "inspect".into(),
                    arguments: "{}".into(),
                },
            }],
        ),
        Message::tool_result("c1", "one"),
    ];
    ChatClient::chat(
        &LlmManager::new(),
        ModelTarget::new("openai", MODEL, Some("test-key"), Some(&base)),
        history,
        Some(&[tool("inspect")]),
    )
    .await
    .unwrap();
    let request = requests.recv().unwrap();
    assert!(request.contains("authorization: Bearer test-key\r\n"));
    let expected = json!({
        "model": MODEL,
        "input": [
            {"role": "user", "content": "hello"},
            {"type": "function_call", "call_id": "c1", "name": "inspect", "arguments": "{}"},
            {"type": "function_call_output", "call_id": "c1", "output": "one"},
        ],
        "stream": false,
        "max_output_tokens": 32_768,
        "store": false,
        "include": ["reasoning.encrypted_content"],
        "reasoning": {"effort": "medium", "summary": "auto"},
        "tools": [{
            "type": "function", "name": "inspect", "description": "The inspect tool",
            "parameters": {"type": "object", "properties": {"path": {"type": "string"}}},
            "strict": false,
        }],
    });
    assert_eq!(
        request.split_once("\r\n\r\n").unwrap().1,
        expected.to_string()
    );
}

#[tokio::test]
async fn two_tool_calls_come_back_and_go_out_again_in_the_namespace() {
    let (fake, _, session, _) = signed_in().await;
    let item = |id: &str, name: &str| {
        json!({"type": "function_call", "id": format!("i-{id}"), "call_id": id,
            "namespace": "glasswork", "name": name, "arguments": "{\"path\":\"a\"}"})
    };
    let output = [item("c1", "inspect"), item("c2", "search")];
    fake.answer(stream_answer(&[
        json!({"type": "response.output_item.added", "item": output[0]}),
        json!({"type": "response.output_item.added", "item": output[1]}),
        json!({"type": "response.completed", "response":
            {"model": MODEL, "status": "completed", "output": output}}),
    ]));
    fake.answer(text_answer("both read"));
    let client = LlmManager::with_chatgpt(session).clone_for_run();
    let tools = [tool("inspect"), tool("search")];
    let question = Message::user("Read both.");
    let asked = ChatClient::chat(&client, target(), vec![question.clone()], Some(&tools))
        .await
        .unwrap();
    let calls = asked.tool_calls.unwrap();
    // Inside the app the names carry no namespace.
    assert_eq!(
        calls
            .iter()
            .map(|call| call.function.name.as_str())
            .collect::<Vec<_>>(),
        ["inspect", "search"]
    );
    let history = vec![
        question,
        Message::assistant_with_tool_calls("", calls),
        Message::tool_result("c1", "one"),
        Message::tool_result("c2", "two"),
    ];
    ChatClient::chat(&client, target(), history, Some(&tools))
        .await
        .unwrap();
    let second = fake.with_requests(RESPONSES, |request| request.json())[1].clone();
    let sent: Vec<_> = second["input"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["type"] == "function_call")
        .map(|item| (item["namespace"].clone(), item["name"].clone()))
        .collect();
    assert_eq!(
        sent,
        vec![
            (json!("glasswork"), json!("inspect")),
            (json!("glasswork"), json!("search")),
        ]
    );
}

#[tokio::test]
async fn a_run_longer_than_an_hour_renews_its_token_once_and_goes_on() {
    let (fake, _, session, clock) = signed_in().await;
    let client = LlmManager::with_chatgpt(session).clone_for_run();
    fake.answer(text_answer("before"));
    ask(&client).await.unwrap();
    clock.advance(4_000);
    fake.answer(text_answer("after"));
    fake.answer(text_answer("after"));
    assert_eq!(ask(&client).await.unwrap().content, "after");
    ask(&client).await.unwrap();
    let tokens = fake.with_requests(RESPONSES, |request| {
        request.bearer().unwrap_or_default().to_string()
    });
    assert_eq!(
        tokens,
        [
            format!("{MARK}-access-1"),
            format!("{MARK}-access-2"),
            format!("{MARK}-access-2")
        ]
    );
}

#[tokio::test]
async fn the_summary_request_streams_too() {
    let (fake, _, session, _) = signed_in().await;
    fake.answer(text_answer("summary"));
    let answer = ChatClient::chat_one_shot(
        &LlmManager::with_chatgpt(session),
        target(),
        vec![Message::user("Summarise.")],
        None,
    )
    .await
    .unwrap();
    assert_eq!(answer.content, "summary");
    let body = fake.with_requests(RESPONSES, |request| request.json())[0].clone();
    assert_eq!(body["stream"], true);
    assert!(body.get("tools").is_none());
}

/// An answer counts only after `response.completed`.
#[tokio::test]
async fn every_other_ending_is_an_incomplete_reply() {
    let delta = json!({"type": "response.output_text.delta", "item_id": "m", "delta": "half"});
    for ending in [
        None,
        Some(json!({"type": "response.incomplete", "response":
            {"status": "incomplete", "incomplete_details": {"reason": "content_filter"}}})),
        Some(json!({"type": "response.failed", "response":
            {"status": "failed", "error": {"code": "server_error", "message": "broke"}}})),
        Some(json!({"type": "error", "code": null, "message": "broke"})),
    ] {
        let (fake, _, session, _) = signed_in().await;
        let events: Vec<_> = std::iter::once(delta.clone()).chain(ending).collect();
        fake.answer(stream_answer(&events));
        let error = ask(&LlmManager::with_chatgpt(session)).await.unwrap_err();
        let incomplete = error
            .downcast_ref::<crate::llm::IncompleteReply>()
            .unwrap_or_else(|| panic!("{events:?}: {error}"));
        assert_eq!(incomplete.partial, "half", "{events:?}");
        assert_eq!(fake.count(RESPONSES), 1);
    }
}

#[tokio::test]
async fn the_plan_limit_sends_one_request_and_ends_the_run() {
    let (fake, _, session, _) = signed_in().await;
    // Its message asks for a retry, and its status is a 429: neither counts.
    fake.answer(refused(429, "subscription_sharing_usage_limit_exceeded"));
    let client = LlmManager::with_chatgpt(session).clone_for_run();
    let outcome = agent(client.clone()).run("hello".into()).await;
    assert_eq!(
        outcome,
        RunOutcome::Limited {
            limit: RunLimit::ChatGptPlan,
            message: "GlassWork has reached its ChatGPT limit.".into(),
        }
    );
    assert_eq!(outcome.error_code(), Some("chatgpt_plan_limit"));
    assert_eq!(outcome.terminal_status(), "failed");
    // The same run sends nothing more, its history summary included.
    let again = ChatClient::chat_one_shot(&client, target(), vec![Message::user("x")], None)
        .await
        .unwrap_err();
    assert!(again.is::<LimitReached>());
    assert_eq!(fake.count(RESPONSES), 1);
}

#[tokio::test]
async fn a_limit_in_mid_stream_keeps_the_draft() {
    let (fake, _, session, _) = signed_in().await;
    fake.answer(stream_answer(&[
        json!({"type": "response.output_text.delta", "item_id": "m", "delta": "Half an answer"}),
        json!({"type": "response.failed", "response": {"status": "failed", "error":
            {"code": "subscription_sharing_usage_limit_exceeded", "message": "limit"}}}),
    ]));
    let outcome = agent(LlmManager::with_chatgpt(session).clone_for_run())
        .run("hello".into())
        .await;
    let RunOutcome::Limited { limit, message } = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(limit, RunLimit::ChatGptPlan);
    assert!(message.starts_with("GlassWork has reached its ChatGPT limit."));
    assert!(message.contains("Half an answer"), "{message}");
    assert_eq!(fake.count(RESPONSES), 1);
}

#[tokio::test]
async fn every_final_refusal_sends_one_request_and_keeps_the_sign_in() {
    for (status, code, words) in [
        (
            403,
            "subscription_sharing_user_not_eligible",
            "OpenAI does not let GlassWork use this account's ChatGPT plan",
        ),
        (
            400,
            "subscription_sharing_unsupported_capability",
            "does not offer part of this request",
        ),
        (
            403,
            "subscription_sharing_route_not_supported",
            "does not take this kind of request",
        ),
        (
            401,
            "subscription_sharing_invalid_user",
            "did not accept your ChatGPT sign-in",
        ),
        (
            403,
            "chatpass_v2_scope_not_authorized",
            "does not allow plan use",
        ),
        (429, "rate_limit_exceeded", "refused this request"),
        (429, "insufficient_quota", "refused this request"),
        (500, "server_error", "refused this request"),
    ] {
        let (fake, _, session, _) = signed_in().await;
        fake.answer(refused(status, code));
        let outcome = agent(LlmManager::with_chatgpt(session.clone()).clone_for_run())
            .run("hello".into())
            .await;
        let RunOutcome::Failed { message } = outcome else {
            panic!("{code}: {outcome:?}");
        };
        for part in [words, code, "req_fake", "GlassWork did not retry"] {
            assert!(message.contains(part), "{code}: {message}");
        }
        // Never the advice for an API key.
        assert!(!message.contains("API key"), "{code}: {message}");
        assert_eq!(fake.count(RESPONSES), 1, "{code}");
        assert!(session.token(None).await.is_ok(), "{code}");
    }
}

#[tokio::test]
async fn a_disconnected_plan_asks_for_a_new_sign_in_once() {
    let (fake, _, session, _) = signed_in().await;
    let client = LlmManager::with_chatgpt(session).clone_for_run();
    fake.disconnect();
    let error = ask(&client).await.unwrap_err();
    assert_stopped(&error);
    assert!(
        error.to_string().contains("ChatGPT connection has ended"),
        "{error}"
    );
    assert_eq!(fake.count(RESPONSES), 1);
    // Nothing more goes out until the person signs in.
    assert_stopped(&ask(&client).await.unwrap_err());
    assert_eq!(fake.count(RESPONSES), 1);
}

#[tokio::test]
async fn an_unavailable_plan_is_tried_again_with_growing_waits_then_stops() {
    let (fake, _, session, _) = signed_in().await;
    fake.answer(refused(503, "subscription_sharing_usage_unavailable"));
    fake.answer(text_answer("back"));
    let mut waits = Vec::new();
    let answer = LlmManager::with_chatgpt(session.clone())
        .chat_streamed(
            target(),
            vec![Message::user("hello")],
            None,
            &mut |delta: StreamDelta<'_>| {
                if let StreamDelta::ProviderRetry(text) = delta {
                    waits.push(text.to_string());
                }
            },
        )
        .await
        .unwrap();
    assert_eq!(answer.content, "back");
    assert_eq!(waits.len(), 1);
    assert!(waits[0].contains("try 2 of 4"), "{waits:?}");
    assert_eq!(fake.count(RESPONSES), 2);

    // The last try ends the request. A wait OpenAI asks for that is longer
    // than GlassWork waits by itself ends it at once.
    let plan = ChatGptPlanAdapter::new(session.clone());
    let bearer = session.token(None).await.unwrap();
    for (tried, retry_after) in [
        (MAX_CHAT_ATTEMPTS - 1, None),
        (0, Some(Duration::from_secs(3_600))),
    ] {
        let mut attempt = tried;
        let error = plan
            .after_refusal(
                Refusal::Unavailable("Not now.".into()),
                &bearer,
                retry_after,
                &mut attempt,
                &mut |_: StreamDelta<'_>| {},
            )
            .await
            .unwrap_err();
        assert_stopped(&error);
        assert!(error.to_string().starts_with("Not now."), "{error}");
    }
}

#[tokio::test]
async fn signing_out_ends_an_answer_in_progress() {
    let (fake, _, session, _) = signed_in().await;
    fake.answer_never();
    let client = LlmManager::with_chatgpt(session.clone()).clone_for_run();
    let running = {
        let client = client.clone();
        tokio::spawn(async move { ask(&client).await })
    };
    while fake.count(RESPONSES) == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(session.sign_out().await.unwrap().confirmed);
    let error = running.await.unwrap().unwrap_err();
    assert_stopped(&error);
    assert!(
        error.to_string().contains("signed out of ChatGPT"),
        "{error}"
    );

    // The run stays ended after a new sign-in; a new run works.
    session
        .sign_in(fake.browser(Reply::default()))
        .await
        .unwrap();
    assert_stopped(&ask(&client).await.unwrap_err());
    fake.answer(text_answer("new run"));
    let new_run = LlmManager::with_chatgpt(session).clone_for_run();
    assert_eq!(ask(&new_run).await.unwrap().content, "new run");
}

#[tokio::test]
async fn a_saved_address_cannot_receive_the_token() {
    let (fake, _, session, _) = signed_in().await;
    let bait = FakeOpenAi::start();
    let client = LlmManager::with_chatgpt(session);
    let mut elsewhere = target();
    let address = bait.endpoints().api;
    elsewhere.base_url = Some(&address);
    let error = ChatClient::chat(&client, elsewhere, vec![Message::user("x")], None)
        .await
        .unwrap_err();
    assert_stopped(&error);
    assert!(
        error.to_string().contains("OpenAI's own address"),
        "{error}"
    );

    // Nor can OpenAI's own address send it on.
    fake.behavior.lock().redirect = Some(bait.origin.clone());
    assert_stopped(&ask(&client).await.unwrap_err());
    assert!(bait.journal.lock().is_empty());
    assert_eq!(fake.count(RESPONSES), 1);
}

#[tokio::test]
async fn no_api_key_is_ever_sent_or_read() {
    let (fake, _, session, _) = signed_in().await;
    fake.answer(text_answer("ok"));
    ask(&LlmManager::with_chatgpt(session.clone()))
        .await
        .unwrap();
    session.sign_out().await.unwrap();
    // Signed out, a target that carries a key still sends nothing.
    let error = ask(&LlmManager::with_chatgpt(session)).await.unwrap_err();
    assert!(error.to_string().contains("signed out"), "{error}");
    assert_eq!(
        fake.with_requests(RESPONSES, |request| request.head.contains("sk-never")),
        [false]
    );
}

#[test]
fn the_plan_has_openais_model_facts_and_no_price() {
    use crate::agent::{context_window::context_window_tokens, model_registry};
    use crate::llm::providers::known_supports_vision;
    let usage = crate::llm::Usage {
        prompt_tokens: 1_000,
        completion_tokens: 1_000,
        total_tokens: 2_000,
        cached_prompt_tokens: None,
        cache_write_prompt_tokens: None,
    };
    assert_eq!(
        context_window_tokens(PROVIDER_ID, MODEL),
        context_window_tokens("openai", MODEL)
    );
    assert!(context_window_tokens(PROVIDER_ID, MODEL).is_some());
    assert_eq!(known_supports_vision(PROVIDER_ID, MODEL), Some(true));
    assert_eq!(context_window_tokens(PROVIDER_ID, "gpt-99"), None);
    assert!(model_registry::compute_cost_usd("openai", MODEL, &usage).is_some());
    assert_eq!(
        model_registry::compute_cost_usd(PROVIDER_ID, MODEL, &usage),
        None
    );
    // No cheaper sibling for summaries: the plan's list decides what exists.
    assert_eq!(model_registry::summarizer_model(PROVIDER_ID, MODEL), None);
}

#[test]
fn a_spending_limit_and_the_plan_are_refused_together() {
    let dir = tempfile::tempdir().unwrap();
    let scope =
        crate::spending::SpendingScope::open(dir.path().join("spend.db"), "plan".into(), 5.0)
            .unwrap();
    let error = crate::llm::budgeted::BudgetedChatClient::new(&LlmManager::new(), scope)
        .validate_target(target())
        .unwrap_err();
    assert!(error.is::<crate::spending::SpendingDenied>());
    assert!(
        error.to_string().contains("no price per request"),
        "{error}"
    );
}

/// SEC-04's rule for this sign-in, end to end: marked tokens go through a
/// sign-in, a renewal and a failed run whose error echoes one, then every
/// file, log line and message is searched for them. The log is captured raw:
/// it must hold no token even before its own redaction.
#[test]
fn no_token_reaches_a_log_an_export_or_a_crash_report() {
    use crate::agent::pinned_constraints::PinnedConstraints;
    use crate::agent::transcript::{RecordingChatClient, RunRecorder};
    use crate::crash_report::{CrashReporter, FrontendCrashReport, FrontendErrorSource, LogFile};

    #[derive(Clone, Default)]
    struct Log(Arc<parking_lot::Mutex<Vec<u8>>>);
    impl std::io::Write for Log {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .finish();
    let dir = tempfile::tempdir().unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let shown = tracing::subscriber::with_default(subscriber, || {
        runtime.block_on(async {
            let (fake, _, session, clock) = signed_in().await;
            clock.advance(3_600);
            fake.answer(json_answer(
                400,
                &json!({"error": {"code": format!("{MARK}-access-2"),
                    "message": format!("Bearer {MARK}-access-2 and {MARK}-refresh-2 are wrong")}}),
            ));
            let recorder = Arc::new(RunRecorder::new(
                dir.path().join("trace"),
                AgentRunProfile::Workroom,
                "chatgpt-session",
                "hello",
                AgentConfig::default(),
                PinnedConstraints::new(),
                None,
                Vec::new(),
            ));
            let client = RecordingChatClient::new(
                Arc::new(LlmManager::with_chatgpt(session.clone()).clone_for_run()),
                recorder.clone(),
            );
            let error = client
                .chat(target(), vec![Message::user("hello")], None)
                .await
                .unwrap_err()
                .to_string();
            fake.answer(text_answer("ok"));
            client
                .chat(target(), vec![Message::user("hello")], None)
                .await
                .unwrap();
            recorder.finish().unwrap();
            CrashReporter::start(dir.path().join("crash"), "9.9.9", None, &LogFile::default())
                .unwrap()
                .record_frontend(&FrontendCrashReport {
                    source: FrontendErrorSource::UnhandledRejection,
                    message: error.clone(),
                    stack: None,
                    component_stack: None,
                })
                .unwrap();
            let status = serde_json::to_string(&session.status().await.unwrap()).unwrap();
            session.sign_out().await.unwrap();
            format!("{error}\n{status}")
        })
    });

    fn files(dir: &std::path::Path, found: &mut Vec<(String, String)>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                files(&path, found);
            } else {
                let text = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
                found.push((path.display().to_string(), text));
            }
        }
    }
    let mut searched = vec![
        ("the message".to_string(), shown),
        (
            "the raw log".to_string(),
            String::from_utf8_lossy(&log.0.lock()).into_owned(),
        ),
    ];
    files(dir.path(), &mut searched);
    assert!(
        searched.len() >= 4,
        "a trace and a crash report were written"
    );
    for (name, text) in &searched {
        assert!(!text.contains(MARK), "{name} holds a token: {text}");
    }
    for (name, value) in std::env::vars_os() {
        assert!(
            !value.to_string_lossy().contains(MARK),
            "{name:?} would hand a token to every program GlassWork starts"
        );
    }
}
