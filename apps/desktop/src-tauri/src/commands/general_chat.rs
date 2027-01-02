//! The engine starts a Chat run.
//!
//! The page sends one request with what the person typed and chose. The
//! thread, the message, the run's row, its context and its tools are made
//! here, and then the run starts, so once the request is in, the start no
//! longer needs the page. Chat is the first mode that starts this way; the
//! others still prepare their runs in the page (`workroomRunService.ts`,
//! `workbenchService.ts`, `grRunService.ts`).

use super::agent::{start_agent_run, AgentState};
use super::conversation::{
    append_user_message, emit_conversation_projection_changed, start_run,
    ConversationAppendUserMessageRequest, ConversationStartRunRequest,
};
use crate::agent::types::PermissionMode;
use crate::agent::{tool_registry, AgentConfig, AgentRunProfile};
use crate::conversation::context::{self, BuildContextInput};
use crate::conversation::store::{self, ConversationThread, ThreadRun};
use crate::security::TrustManager;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

const MODE: &str = "chat";
/// A Chat run's session id is this plus its thread's id.
const RUNTIME_PREFIX: &str = "general-chat:";
const MAX_TOOL_CALLS: u32 = 4;
const TITLE_CHARS: usize = 64;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GeneralChatStartRequest {
    /// The page names a new thread itself: a run's first events can arrive
    /// before this command answers, and the page must know them as its own.
    pub thread_id: String,
    pub new_thread: bool,
    pub content: String,
    /// Set when this message replaces one the user edited.
    pub edit_of_message_id: Option<String>,
    pub provider_type: String,
    pub model: String,
    pub base_url: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GeneralChatStarted {
    pub thread: ConversationThread,
    /// The run's row: `failed`, with the reason, when the run could not start.
    pub run: ThreadRun,
}

/// Told of each ledger change as it is made: thread, run and event type.
type Announce<'a> = dyn Fn(&str, Option<&str>, &str) + 'a;

#[tauri::command]
pub async fn general_chat_start(
    request: GeneralChatStartRequest,
    app: tauri::AppHandle,
    agent_state: tauri::State<'_, Arc<AgentState>>,
    trust_manager: tauri::State<'_, Arc<Mutex<TrustManager>>>,
) -> Result<GeneralChatStarted, String> {
    let announce = |thread_id: &str, run_id: Option<&str>, event: &str| {
        emit_conversation_projection_changed(&app, thread_id, run_id, Some(event), None);
    };
    let mut started = record_turn(&request, &announce)?;
    let launched = prompt_for(&started.run, &announce).and_then(|prompt| {
        start_agent_run(
            format!("{RUNTIME_PREFIX}{}", started.thread.id),
            prompt,
            run_config(&request, &started.run),
            app.clone(),
            agent_state.inner(),
            trust_manager.inner(),
        )
    });
    if let Err(error) = launched {
        started.run = record_failed_start(&started.run, error, &announce)?;
    }
    Ok(started)
}

/// Write the user's message and a running run for it, in the thread named or
/// a new one.
fn record_turn(
    request: &GeneralChatStartRequest,
    announce: &Announce,
) -> Result<GeneralChatStarted, String> {
    let content = request.content.trim();
    if content.is_empty() {
        return Err("Enter a message before sending.".to_string());
    }
    if request.provider_type.trim().is_empty() || request.model.trim().is_empty() {
        return Err("Configure a model in Settings -> Models before starting Chat.".to_string());
    }
    let thread = if request.new_thread {
        let thread = create_thread(&request.thread_id, content)?;
        announce(&thread.id, None, "thread.created");
        thread
    } else {
        chat_thread(&request.thread_id)?
    };
    let message = append_user_message(ConversationAppendUserMessageRequest {
        thread_id: thread.id.clone(),
        content: content.to_string(),
        mode: Some(MODE.to_string()),
        attachments: Some(serde_json::json!([])),
        display_label: None,
        edit_of_message_id: request.edit_of_message_id.clone(),
    })?;
    announce(&thread.id, None, "message.appended");
    let run = start_run(ConversationStartRunRequest {
        thread_id: thread.id.clone(),
        user_message_id: message.id,
        mode: Some(MODE.to_string()),
        provider: Some(request.provider_type.clone()),
        model: Some(request.model.clone()),
        metadata: None,
    })?;
    announce(&thread.id, Some(&run.id), "run.started");
    Ok(GeneralChatStarted { thread, run })
}

fn create_thread(thread_id: &str, content: &str) -> Result<ConversationThread, String> {
    // The id becomes part of a session id, which names folders.
    let named_like_ours = thread_id
        .strip_prefix("thread_")
        .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok());
    if !named_like_ours {
        return Err(format!("\"{thread_id}\" cannot name a new Chat thread."));
    }
    if stored_thread(thread_id)?.is_some() {
        return Err(format!("Chat thread {thread_id} already exists."));
    }
    store::ensure_thread(store::EnsureThreadInput {
        id: thread_id.to_string(),
        project_id: None,
        title: Some(title(content)),
        mode: Some(MODE.to_string()),
    })
    .map_err(|error| error.to_string())
}

fn chat_thread(thread_id: &str) -> Result<ConversationThread, String> {
    let thread =
        stored_thread(thread_id)?.ok_or_else(|| format!("thread {thread_id} does not exist"))?;
    if thread.mode != MODE || thread.project_id.is_some() {
        return Err(
            "The selected conversation is not a project-independent Chat thread.".to_string(),
        );
    }
    Ok(thread)
}

fn stored_thread(thread_id: &str) -> Result<Option<ConversationThread>, String> {
    store::get_thread(thread_id).map_err(|error| error.to_string())
}

/// A new thread's title: its first message on one line, cut at a word when
/// one ends late enough.
fn title(content: &str) -> String {
    let compact = content.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.chars().count() <= TITLE_CHARS {
        return compact;
    }
    let prefix: Vec<char> = compact.chars().take(TITLE_CHARS).collect();
    let end = match prefix.iter().rposition(|character| *character == ' ') {
        Some(space) if space >= 40 => space,
        _ => TITLE_CHARS,
    };
    let kept: String = prefix[..end].iter().collect();
    format!("{}...", kept.trim_end())
}

/// The user's message with the conversation before it.
fn prompt_for(run: &ThreadRun, announce: &Announce) -> Result<String, String> {
    let built = context::build_context(BuildContextInput {
        thread_id: run.thread_id.clone(),
        run_id: run.id.clone(),
        user_message_id: run.user_message_id.clone(),
        mode: Some(MODE.to_string()),
        token_budget: None,
        current_prompt: None,
    })
    .map_err(|error| error.to_string())?;
    announce(&run.thread_id, Some(&run.id), "context.snapshot_recorded");
    Ok(built.prompt)
}

fn run_config(request: &GeneralChatStartRequest, run: &ThreadRun) -> AgentConfig {
    let profile = AgentRunProfile::Chat;
    AgentConfig {
        provider_type: request.provider_type.clone(),
        model: request.model.clone(),
        base_url: request.base_url.clone(),
        max_tool_calls: Some(MAX_TOOL_CALLS),
        tools: tool_registry::tool_names_for_profile(profile)
            .into_iter()
            .map(String::from)
            .collect(),
        // Chat has no approval card, so whatever would ask is refused.
        permission_mode: Some(PermissionMode::DontAsk),
        profile: Some(profile),
        conversation_thread_id: Some(run.thread_id.clone()),
        conversation_run_id: Some(run.id.clone()),
        ..AgentConfig::default()
    }
}

/// End a run whose loop never started, so that its thread takes the next
/// message. When even that cannot be written, the first error is the one to
/// report.
fn record_failed_start(
    run: &ThreadRun,
    error: String,
    announce: &Announce,
) -> Result<ThreadRun, String> {
    let ended = store::persist_run_terminal(store::PersistRunTerminalInput {
        run_id: run.id.clone(),
        status: "failed".to_string(),
        message: Some(store::TerminalAssistantMessage {
            content: format!("I could not complete that response: {error}"),
            metadata: serde_json::json!({}),
        }),
        citations: Vec::new(),
        error_code: Some("start_failed".to_string()),
        error_message: Some(error.clone()),
    })
    .map_err(|store_error| {
        tracing::warn!("Could not record a Chat run's failed start: {store_error}");
        error
    })?;
    announce(&run.thread_id, Some(&run.id), "message.appended");
    announce(&run.thread_id, Some(&run.id), "run.failed");
    Ok(ended.run)
}

#[cfg(test)]
#[path = "general_chat_tests.rs"]
mod tests;
