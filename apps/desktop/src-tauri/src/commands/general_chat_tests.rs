use super::*;
use rusqlite::Connection;
use serde_json::json;

fn open_store() {
    let _ = crate::storage::db::init_with_connection(Connection::open_in_memory().unwrap());
}

fn new_thread_id() -> String {
    format!("thread_{}", uuid::Uuid::new_v4())
}

/// The request as `generalChatService.ts` sends it.
fn request(thread_id: &str, new_thread: bool, content: &str) -> GeneralChatStartRequest {
    serde_json::from_value(json!({
        "threadId": thread_id,
        "newThread": new_thread,
        "content": content,
        "editOfMessageId": null,
        "providerType": "anthropic",
        "model": "chat-model",
        "baseUrl": null,
    }))
    .unwrap()
}

/// Record one turn and give back what it announced.
fn turn(request: &GeneralChatStartRequest) -> (Result<GeneralChatStarted, String>, Vec<String>) {
    let announced = Mutex::new(Vec::new());
    let started = record_turn(request, &|_, _, event| {
        announced.lock().push(event.to_string());
    });
    (started, announced.into_inner())
}

/// Record one turn and answer it, as a finished run leaves it.
fn answered_turn(request: &GeneralChatStartRequest, answer: &str) -> GeneralChatStarted {
    let started = turn(request).0.unwrap();
    store::persist_final_answer(&started.thread.id, &started.run.id, answer, &[]).unwrap();
    started
}

fn messages(thread_id: &str) -> Vec<store::ThreadMessage> {
    store::load_active_branch(thread_id, None).unwrap()
}

#[test]
fn a_new_chat_gets_its_thread_its_message_and_a_running_run() {
    open_store();
    let id = new_thread_id();
    let (started, announced) = turn(&request(&id, true, "  What changed today?\n"));
    let GeneralChatStarted { thread, run } = started.unwrap();

    assert_eq!(
        announced,
        ["thread.created", "message.appended", "run.started"]
    );
    assert_eq!(thread.id, id);
    assert_eq!(thread.title, "What changed today?");
    assert_eq!(thread.mode, "chat");
    assert_eq!(thread.project_id, None);
    let written = messages(&id);
    assert_eq!(written.len(), 1);
    assert_eq!(written[0].content, "What changed today?");
    assert_eq!(written[0].role, "user");
    assert_eq!(written[0].metadata, json!({ "attachments": [] }));
    assert_eq!(run.user_message_id, written[0].id);
    assert_eq!(run.status, "running");
    assert_eq!(run.mode, "chat");
    assert_eq!(run.provider.as_deref(), Some("anthropic"));
    assert_eq!(run.model.as_deref(), Some("chat-model"));
}

/// The page used to write this config. The engine must write the same one.
#[test]
fn the_run_is_configured_as_the_page_configured_it() {
    open_store();
    let request = request(&new_thread_id(), true, "Hello");
    let run = turn(&request).0.unwrap().run;
    let from_the_page: AgentConfig = serde_json::from_value(json!({
        "providerType": "anthropic",
        "model": "chat-model",
        "maxIterations": 0,
        "maxToolCalls": 4,
        "tools": tool_registry::tool_names_for_profile(AgentRunProfile::Chat),
        "permissionMode": "dont_ask",
        "projectId": null,
        "profile": "chat",
        "conversationThreadId": run.thread_id,
        "conversationRunId": run.id,
        "attachments": [],
        "pinnedConstraints": [],
    }))
    .unwrap();
    assert_eq!(
        serde_json::to_value(run_config(&request, &run)).unwrap(),
        serde_json::to_value(from_the_page).unwrap()
    );
}

#[test]
fn the_prompt_holds_the_earlier_turns_and_the_new_message() {
    open_store();
    let id = new_thread_id();
    answered_turn(&request(&id, true, "Name a river"), "The Loire.");
    let run = turn(&request(&id, false, "How long is it?")).0.unwrap().run;
    let announced = Mutex::new(Vec::new());
    let prompt = prompt_for(&run, &|_, _, event| {
        announced.lock().push(event.to_string())
    })
    .unwrap();

    assert_eq!(announced.into_inner(), ["context.snapshot_recorded"]);
    for said in ["Name a river", "The Loire.", "How long is it?"] {
        assert!(prompt.contains(said), "{said:?} is missing from {prompt}");
    }
}

#[test]
fn an_edited_message_replaces_the_one_it_came_from() {
    open_store();
    let id = new_thread_id();
    let first = answered_turn(&request(&id, true, "Name a river"), "The Loire.");
    let mut edited = request(&id, false, "Name a lake");
    edited.edit_of_message_id = Some(first.run.user_message_id);
    turn(&edited).0.unwrap();

    let written: Vec<String> = messages(&id).into_iter().map(|m| m.content).collect();
    assert_eq!(written, ["Name a lake"]);
}

/// Each of these is refused before anything is written or announced.
#[test]
fn a_turn_that_cannot_be_taken_writes_nothing() {
    open_store();
    let refused = |request: &GeneralChatStartRequest| {
        let (result, announced) = turn(request);
        assert!(announced.is_empty(), "{announced:?}");
        result.unwrap_err()
    };

    let id = new_thread_id();
    assert_eq!(
        refused(&request(&id, true, " \n ")),
        "Enter a message before sending."
    );
    let mut no_model = request(&id, true, "Hello");
    no_model.model = " ".to_string();
    assert!(refused(&no_model).contains("Settings -> Models"));
    assert!(stored_thread(&id).unwrap().is_none());

    for name in ["", "thread_", "thread_../../elsewhere", "someone-elses"] {
        assert!(refused(&request(name, true, "Hello")).contains("cannot name"));
    }
    assert!(refused(&request(&id, false, "Hello")).contains("does not exist"));

    answered_turn(&request(&id, true, "Hello"), "Hi.");
    assert!(refused(&request(&id, true, "Hello again")).contains("already exists"));
    assert_eq!(messages(&id).len(), 2);

    let work = new_thread_id();
    store::ensure_thread(store::EnsureThreadInput {
        id: work.clone(),
        project_id: None,
        title: None,
        mode: Some("work".to_string()),
    })
    .unwrap();
    assert!(refused(&request(&work, false, "Hello")).contains("not a project-independent"));
    assert!(messages(&work).is_empty());
}

#[test]
fn a_failed_start_ends_the_run_and_frees_its_thread() {
    open_store();
    let id = new_thread_id();
    let run = turn(&request(&id, true, "Hello")).0.unwrap().run;
    let announced = Mutex::new(Vec::new());
    let ended = record_failed_start(&run, "the disk is full".to_string(), &|_, _, event| {
        announced.lock().push(event.to_string())
    })
    .unwrap();

    assert_eq!(announced.into_inner(), ["message.appended", "run.failed"]);
    assert_eq!(ended.status, "failed");
    assert_eq!(ended.error_code.as_deref(), Some("start_failed"));
    assert_eq!(ended.error_message.as_deref(), Some("the disk is full"));
    assert_eq!(
        messages(&id).last().unwrap().content,
        "I could not complete that response: the disk is full"
    );
    turn(&request(&id, false, "Again")).0.unwrap();
}

#[test]
fn a_title_is_the_first_message_on_one_line() {
    assert_eq!(
        title("  Explain   compound\ninterest  "),
        "Explain compound interest"
    );
    assert_eq!(title(&"x".repeat(100)), format!("{}...", "x".repeat(64)));
    let words = "word ".repeat(20);
    assert_eq!(title(&words), format!("{}...", "word ".repeat(12).trim()));
    // Cut between characters, never inside one.
    assert_eq!(title(&"é".repeat(100)), format!("{}...", "é".repeat(64)));
}
