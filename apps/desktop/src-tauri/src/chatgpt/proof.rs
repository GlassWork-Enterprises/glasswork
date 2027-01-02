//! The proof: GlassWork's own sign-in and request code against the real
//! OpenAI, with a person at the browser. It confirms what `wire` assumes.
//! Ignored, because it needs a ChatGPT plan and uses a little of it.
//!
//! From `apps/desktop/src-tauri`:
//!
//! ```text
//! mkdir -p ../dist && cargo test --lib chatgpt_plan_proof -- --ignored --nocapture
//! ```
//!
//! It prints one line for each step and no token, code or sign-in address.
//! The sign-in lives in this test's memory and is revoked at the end, so
//! nothing is written to this computer. ChatGPT's settings may keep listing
//! GlassWork: each run registers it anew.

use super::fake_openai::MemoryStore;
use super::session::{Session, SignInError, SignInState};
use super::wire::Endpoints;
use super::PROVIDER_ID;
use crate::llm::{ChatClient, LlmManager, Message, ModelTarget, StreamDelta, ToolDefinition};
use std::sync::Arc;

/// Opens the person's browser. The address goes to no output.
fn open_browser(address: &str) -> Result<(), SignInError> {
    let (program, first) = if cfg!(target_os = "macos") {
        ("open", None)
    } else if cfg!(windows) {
        ("rundll32", Some("url.dll,FileProtocolHandler"))
    } else {
        ("xdg-open", None)
    };
    std::process::Command::new(program)
        .args(first)
        .arg(address)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .ok()
        .filter(|status| status.success())
        .map(|_| ())
        .ok_or(SignInError::NoBrowser)
}

#[tokio::test]
#[ignore = "needs a person, a browser and a ChatGPT plan"]
async fn chatgpt_plan_proof() {
    let session = Session::new(
        Endpoints::default(),
        Arc::new(MemoryStore::default()),
        Box::new(|| chrono::Utc::now().timestamp()),
    );
    println!(
        "1. Your browser opens now. Sign in to ChatGPT there and allow GlassWork to use your plan."
    );
    let status = session
        .sign_in(open_browser)
        .await
        .unwrap_or_else(|error| panic!("STEP 1 FAILED, sign-in: {error}"));
    assert_eq!(status.state, SignInState::SignedIn);
    assert!(
        status.plan_enabled,
        "STEP 1 FAILED: signed in, but OpenAI did not grant plan use"
    );
    println!("   OK. Signed in, and plan use is allowed.");

    let list = session.models().await;
    if let Some(error) = list.error {
        panic!("STEP 2 FAILED, model list: {error}");
    }
    println!("2. OK. Your plan offers {} models:", list.models.len());
    for model in &list.models {
        println!("   - {} ({})", model.display_name, model.slug);
    }
    let model = std::env::var("GLASSWORK_PROOF_MODEL")
        .ok()
        .or_else(|| list.models.first().map(|model| model.slug.clone()))
        .expect("STEP 2 FAILED: the list is empty");
    println!("   Using {model}.");

    let client = LlmManager::with_chatgpt(session.clone()).clone_for_run();
    let target = ModelTarget::new(PROVIDER_ID, &model, None, None);
    let mut streamed = 0;
    let answer = client
        .chat_streamed(
            target,
            vec![Message::user("Reply with exactly: GlassWork proof")],
            None,
            &mut |delta: StreamDelta<'_>| {
                streamed += usize::from(matches!(delta, StreamDelta::Answer(_)));
            },
        )
        .await
        .unwrap_or_else(|error| panic!("STEP 3 FAILED, text answer: {error}"));
    println!(
        "3. OK. Text answer in {streamed} pieces: {}",
        answer.content.trim()
    );

    let tool = ToolDefinition {
        name: "add_numbers".into(),
        description: "Add two whole numbers.".into(),
        parameters: serde_json::json!({
            "type": "object",
            "properties": {"a": {"type": "integer"}, "b": {"type": "integer"}},
            "required": ["a", "b"],
        }),
    };
    let question = Message::user(
        "Use the add_numbers tool to add 19 and 23, then tell me the result in one sentence.",
    );
    let tools = Some(std::slice::from_ref(&tool));
    let asked = ChatClient::chat(&client, target, vec![question.clone()], tools)
        .await
        .unwrap_or_else(|error| panic!("STEP 4 FAILED, asking for the tool: {error}"));
    let calls = asked
        .tool_calls
        .clone()
        .expect("STEP 4 FAILED: the model did not call the tool");
    assert_eq!(calls[0].function.name, "add_numbers", "STEP 4 FAILED");
    println!("4. OK. The model called add_numbers.");

    // A renewed token between the two turns, as in a run longer than an hour.
    let bearer = session
        .token(None)
        .await
        .unwrap_or_else(|error| panic!("STEP 5 FAILED, token: {error}"));
    session
        .check_refused(&bearer)
        .await
        .unwrap_or_else(|error| panic!("STEP 5 FAILED, renewing the sign-in: {error}"));
    println!("5. OK. The sign-in renewed itself.");

    let mut history = vec![
        question,
        Message::assistant_with_tool_calls(asked.content, calls.clone())
            .with_reasoning_details(asked.reasoning_details.unwrap_or_default()),
    ];
    history.extend(
        calls
            .iter()
            .map(|call| Message::tool_result(&call.id, "42")),
    );
    let finished = ChatClient::chat(&client, target, history, tools)
        .await
        .unwrap_or_else(|error| panic!("STEP 6 FAILED, returning the tool's result: {error}"));
    assert!(
        finished.content.contains("42"),
        "STEP 6 FAILED: the answer does not use the result: {}",
        finished.content
    );
    println!("6. OK. Final answer: {}", finished.content.trim());

    let signed_out = session.sign_out().await.expect("STEP 7 FAILED, sign-out");
    println!(
        "7. {} Signed out here{}.",
        if signed_out.confirmed {
            "OK."
        } else {
            "NOT CONFIRMED."
        },
        if signed_out.confirmed {
            ", and OpenAI confirmed it"
        } else {
            ", but OpenAI did not confirm it: disconnect GlassWork in ChatGPT's settings"
        }
    );
    println!("PROOF COMPLETE. If any step failed, copy its line: it holds no secret.");
}
