use chrono::Duration;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;

use crate::agent::evidence::{
    resolve_supported_evidence_anchor, EvidenceAnchor, EvidenceRecord, EvidenceRegistry,
    NUMERIC_CELL_EVIDENCE_KEY,
};
use crate::agent::spreadsheet_model_tools::{
    resolve_answer_anchors, AnswerModels, ResolvedAnswerAnchor,
};
use crate::conversation::context::{self, BuildContextInput, BuiltContext};
use crate::conversation::store::{
    self, AppendMessageInput, AppendRunEventInput, Citation, ConversationThread, CreateThreadInput,
    CreateThreadOutputInput, EnsureThreadInput, ForkThreadInput, PersistRunTerminalInput,
    ProjectThreadListing, RunEvent, SetThreadModeInput, SourceRef, StartRunInput,
    TerminalAssistantMessage, ThreadMessage, ThreadOutput, ThreadRun, ToolCallRecord,
};
use crate::llm::MessageRole;
use tauri::{AppHandle, Emitter};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationCreateThreadRequest {
    pub project_id: Option<String>,
    pub title: Option<String>,
    pub mode: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationEnsureThreadRequest {
    pub thread_id: String,
    pub project_id: Option<String>,
    pub title: Option<String>,
    pub mode: Option<String>,
    pub import_session_history: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationListThreadsRequest {
    pub project_id: Option<String>,
    pub mode: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationListThreadsForProjectsRequest {
    pub project_ids: Vec<Option<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationRenameThreadRequest {
    pub thread_id: String,
    pub title: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationSetThreadModeRequest {
    pub thread_id: String,
    pub mode: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationPinThreadRequest {
    pub thread_id: String,
    pub pinned: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationReorderThreadRequest {
    pub thread_id: String,
    pub sort_order: f64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationDeleteThreadRequest {
    pub thread_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationForkThreadRequest {
    pub thread_id: String,
    pub target_thread_id: Option<String>,
    pub from_message_id: Option<String>,
    pub from_message_sequence: Option<i64>,
    pub title: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationLoadTranscriptRequest {
    pub thread_id: String,
    pub limit: Option<i64>,
    pub before_message_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationSelectThreadRequest {
    pub thread_id: String,
    pub limit: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationThreadSelection {
    pub thread: ConversationThread,
    pub messages: Vec<ThreadMessage>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationAppendUserMessageRequest {
    pub thread_id: String,
    pub content: String,
    pub mode: Option<String>,
    pub attachments: Option<Value>,
    /// Presentation-only label; the full content remains the execution payload.
    pub display_label: Option<String>,
    /// Set when this message REPLACES an earlier one the user edited. The
    /// new message is appended as that message's sibling — same parent,
    /// `retry_of_message_id` pointing back at it — so the active branch
    /// walks past the original. The abandoned wording and the run it
    /// started stay in the ledger as history but leave the context the
    /// next run is built from.
    pub edit_of_message_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationStartRunRequest {
    pub thread_id: String,
    pub user_message_id: String,
    pub mode: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub metadata: Option<Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationTerminalMessageRequest {
    pub content: String,
    pub metadata: Option<Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationFinalizeRunRequest {
    pub run_id: String,
    pub status: String,
    pub message: Option<ConversationTerminalMessageRequest>,
    #[serde(default)]
    pub citations: Vec<EvidenceRecord>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationFinalizedRun {
    pub run: ThreadRun,
    pub message: Option<ThreadMessage>,
    pub citations: Vec<Citation>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationAppendRunEventRequest {
    pub run_id: String,
    pub thread_id: String,
    pub event_type: String,
    pub summary: String,
    pub detail: Option<Value>,
    pub group_id: Option<String>,
    pub parent_event_id: Option<String>,
    pub status: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationLoadRunTraceRequest {
    pub run_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationListThreadRunsRequest {
    pub thread_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationListToolCallsRequest {
    pub run_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationBuildContextRequest {
    pub thread_id: String,
    pub run_id: String,
    pub user_message_id: String,
    pub mode: Option<String>,
    pub token_budget: Option<i64>,
    pub current_prompt: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationCreateOutputRequest {
    pub id: Option<String>,
    pub thread_id: String,
    pub run_id: Option<String>,
    pub kind: String,
    pub title: String,
    pub status: Option<String>,
    pub path: Option<String>,
    pub content: Option<Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationListOutputsRequest {
    pub thread_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationListCitationsRequest {
    pub assistant_message_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationResolveMessageAnchorsRequest {
    pub assistant_message_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationInspectCitationRequest {
    pub citation_id: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationCitationInspection {
    pub citation: Citation,
    pub source: SourceRef,
    pub passage_text: String,
    pub excerpt: String,
    pub claim_text: Option<String>,
    pub anchor_kind: Option<String>,
    pub anchor_label: Option<String>,
    pub page_number: Option<i64>,
    pub slide_number: Option<i64>,
    pub timecode_start_seconds: Option<f64>,
    pub timecode_end_seconds: Option<f64>,
    pub bbox: Option<[f32; 4]>,
    pub captured_at: Option<String>,
    pub snapshot_hash: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ConversationLedgerEventNotification {
    thread_id: String,
    run_id: Option<String>,
    event_type: Option<String>,
    sequence: Option<i64>,
}

#[tauri::command]
pub async fn conversation_create_thread(
    app: AppHandle,
    request: ConversationCreateThreadRequest,
) -> Result<ConversationThread, String> {
    let thread = store::create_thread(CreateThreadInput {
        project_id: request.project_id,
        title: request.title,
        mode: request.mode,
    })
    .map_err(|error| error.to_string())?;
    emit_conversation_projection_changed(&app, &thread.id, None, Some("thread.created"), None);
    Ok(thread)
}

#[tauri::command]
pub async fn conversation_ensure_thread(
    request: ConversationEnsureThreadRequest,
) -> Result<ConversationThread, String> {
    let thread = store::ensure_thread(EnsureThreadInput {
        id: request.thread_id.clone(),
        project_id: request.project_id,
        title: request.title,
        mode: request.mode,
    })
    .map_err(|error| error.to_string())?;

    if request.import_session_history.unwrap_or(false) {
        import_legacy_session_history_if_empty(&thread).map_err(|error| error.to_string())?;
    }

    store::get_thread(&request.thread_id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "thread was not found after ensure".to_string())
}

#[tauri::command]
pub async fn conversation_select_thread(
    request: ConversationSelectThreadRequest,
) -> Result<ConversationThreadSelection, String> {
    let selection = store::select_thread(&request.thread_id, request.limit)
        .map_err(|error| error.to_string())?;
    Ok(ConversationThreadSelection {
        thread: selection.thread,
        messages: selection.messages,
    })
}

#[tauri::command]
pub async fn conversation_list_threads(
    request: ConversationListThreadsRequest,
) -> Result<Vec<ConversationThread>, String> {
    store::list_threads(request.project_id.as_deref(), request.mode.as_deref()).map_err(|error| {
        tracing::error!(
            target: "conversation",
            project_id = ?request.project_id,
            mode = ?request.mode,
            "could not list conversation threads: {error}"
        );
        error.to_string()
    })
}

#[tauri::command]
pub async fn conversation_list_threads_for_projects(
    request: ConversationListThreadsForProjectsRequest,
) -> Result<Vec<ProjectThreadListing>, String> {
    store::list_threads_for_projects(&request.project_ids).map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn conversation_rename_thread(
    app: AppHandle,
    request: ConversationRenameThreadRequest,
) -> Result<ConversationThread, String> {
    let thread = store::rename_thread(&request.thread_id, &request.title)
        .map_err(|error| error.to_string())?;
    emit_conversation_projection_changed(&app, &thread.id, None, Some("thread.renamed"), None);
    Ok(thread)
}

#[tauri::command]
pub async fn conversation_set_thread_mode(
    app: AppHandle,
    request: ConversationSetThreadModeRequest,
) -> Result<ConversationThread, String> {
    let thread = store::set_thread_mode(SetThreadModeInput {
        thread_id: request.thread_id,
        mode: request.mode,
    })
    .map_err(|error| error.to_string())?;
    emit_conversation_projection_changed(&app, &thread.id, None, Some("thread.mode_changed"), None);
    Ok(thread)
}

#[tauri::command]
pub async fn conversation_pin_thread(
    app: AppHandle,
    request: ConversationPinThreadRequest,
) -> Result<ConversationThread, String> {
    let thread = store::set_thread_pinned(&request.thread_id, request.pinned)
        .map_err(|error| error.to_string())?;
    emit_conversation_projection_changed(&app, &thread.id, None, Some("thread.pinned"), None);
    Ok(thread)
}

#[tauri::command]
pub async fn conversation_reorder_thread(
    app: AppHandle,
    request: ConversationReorderThreadRequest,
) -> Result<ConversationThread, String> {
    let thread = store::set_thread_sort_order(&request.thread_id, request.sort_order)
        .map_err(|error| error.to_string())?;
    emit_conversation_projection_changed(
        &app,
        &thread.id,
        None,
        Some("thread.sort_order_changed"),
        None,
    );
    Ok(thread)
}

#[tauri::command]
pub async fn conversation_delete_thread(
    app: AppHandle,
    request: ConversationDeleteThreadRequest,
    agent_state: tauri::State<'_, std::sync::Arc<crate::commands::agent::AgentState>>,
    programs: tauri::State<'_, std::sync::Arc<crate::managed_programs::ProgramManager>>,
) -> Result<ConversationThread, String> {
    // A run on this thread stops first, and so do the programs it left running. Deleting under it cascades the
    // ledger away while the loop keeps calling tools, and every later
    // append fails. Runs register under their thread id, a run on a copy
    // included: the copy changes the working folder, not the session.
    crate::commands::agent::stop_thread(&agent_state, &programs, request.thread_id.trim()).await;
    let thread = store::delete_thread(&request.thread_id).map_err(|error| error.to_string())?;
    emit_conversation_projection_changed(&app, &thread.id, None, Some("thread.deleted"), None);
    Ok(thread)
}

#[tauri::command]
pub async fn conversation_fork_thread(
    app: AppHandle,
    request: ConversationForkThreadRequest,
) -> Result<ConversationThread, String> {
    let thread = store::fork_thread(ForkThreadInput {
        thread_id: request.thread_id,
        target_thread_id: request.target_thread_id,
        from_message_id: request.from_message_id,
        from_message_sequence: request.from_message_sequence,
        title: request.title,
    })
    .map_err(|error| error.to_string())?;
    emit_conversation_projection_changed(&app, &thread.id, None, Some("thread.created"), None);
    Ok(thread)
}

#[tauri::command]
pub async fn conversation_load_transcript(
    request: ConversationLoadTranscriptRequest,
) -> Result<Vec<ThreadMessage>, String> {
    // Both arms must resolve the same branch: the cursor arm continues the
    // active-branch walk above the cursor message, so paging older never
    // pulls in sibling (retried/abandoned) branches.
    if let Some(before_message_id) = request.before_message_id.as_deref() {
        return store::load_message_branch_before(
            &request.thread_id,
            before_message_id,
            request.limit,
        )
        .map_err(|error| error.to_string());
    }
    store::load_active_branch(&request.thread_id, request.limit).map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn conversation_append_user_message(
    app: AppHandle,
    request: ConversationAppendUserMessageRequest,
) -> Result<ThreadMessage, String> {
    let thread = require_thread(&request.thread_id)?;
    let content = request.content.trim().to_string();
    if content.is_empty() {
        return Err("message content is required".to_string());
    }
    let mut metadata = request
        .attachments
        .map(|attachments| json!({ "attachments": attachments }))
        .unwrap_or_else(|| json!({}));
    if request.display_label.as_deref() == Some("Implement approved plan") {
        metadata["displayLabel"] = json!("Implement approved plan");
    }
    // An edit branches from where the replaced message branched, not from
    // the active leaf: parenting it to the leaf would leave the original
    // (and the stopped run under it) on the branch the next context reads.
    let edited = match request.edit_of_message_id.as_deref() {
        Some(message_id) => {
            let replaced = store::get_message(message_id)
                .map_err(|error| error.to_string())?
                .ok_or_else(|| format!("edited message {message_id} was not found"))?;
            if replaced.thread_id != thread.id {
                return Err("edited message belongs to a different thread".to_string());
            }
            if replaced.role != "user" {
                return Err("only a user message can be edited".to_string());
            }
            Some(replaced)
        }
        None => None,
    };
    let message = store::append_message(AppendMessageInput {
        id: None,
        thread_id: thread.id,
        project_id: thread.project_id,
        parent_message_id: edited
            .as_ref()
            .and_then(|replaced| replaced.parent_message_id.clone()),
        // A replaced root message has no parent, and the edit must become a
        // root too — falling back to the active leaf would chain it under
        // the very message it replaces.
        use_active_leaf_parent: edited.is_none(),
        role: "user".to_string(),
        mode: request.mode.unwrap_or_else(|| "work".to_string()),
        content,
        content_format: None,
        status: None,
        source: "user".to_string(),
        created_at: None,
        run_id: None,
        retry_of_message_id: edited.map(|replaced| replaced.id),
        metadata,
    })
    .map_err(|error| error.to_string())?;
    emit_conversation_projection_changed(
        &app,
        &message.thread_id,
        message.run_id.as_deref(),
        Some("message.appended"),
        None,
    );
    Ok(message)
}

#[tauri::command]
pub async fn conversation_start_run(
    app: AppHandle,
    request: ConversationStartRunRequest,
) -> Result<ThreadRun, String> {
    let thread = require_thread(&request.thread_id)?;
    store::set_active_leaf_message(&thread.id, &request.user_message_id)
        .map_err(|error| error.to_string())?;
    let run = store::start_run(StartRunInput {
        id: None,
        thread_id: thread.id,
        project_id: thread.project_id,
        user_message_id: request.user_message_id,
        mode: request.mode.unwrap_or(thread.mode),
        provider: request.provider,
        model: request.model,
        retry_of_run_id: None,
        metadata: request.metadata.unwrap_or_else(|| json!({})),
    })
    .map_err(|error| error.to_string())?;
    emit_conversation_projection_changed(
        &app,
        &run.thread_id,
        Some(&run.id),
        Some("run.started"),
        None,
    );
    Ok(run)
}

#[tauri::command]
pub async fn conversation_finalize_run(
    app: AppHandle,
    request: ConversationFinalizeRunRequest,
) -> Result<ConversationFinalizedRun, String> {
    let persisted = store::persist_run_terminal(PersistRunTerminalInput {
        run_id: request.run_id,
        status: request.status,
        message: request.message.map(|message| TerminalAssistantMessage {
            content: message.content,
            metadata: message.metadata.unwrap_or_else(|| json!({})),
        }),
        citations: request.citations,
        error_code: request.error_code,
        error_message: request.error_message,
    })
    .map_err(|error| error.to_string())?;
    if persisted.changed {
        if let Some(message) = persisted.message.as_ref() {
            emit_conversation_projection_changed(
                &app,
                &message.thread_id,
                message.run_id.as_deref(),
                Some("message.appended"),
                None,
            );
        }
        if !persisted.citations.is_empty() {
            emit_conversation_projection_changed(
                &app,
                &persisted.run.thread_id,
                Some(&persisted.run.id),
                Some("citation.added"),
                None,
            );
        }
        let event_type = match persisted.run.status.as_str() {
            "failed" => "run.failed",
            "cancelled" => "run.cancelled",
            _ => "run.finished",
        };
        emit_conversation_projection_changed(
            &app,
            &persisted.run.thread_id,
            Some(&persisted.run.id),
            Some(event_type),
            None,
        );
    }
    Ok(ConversationFinalizedRun {
        run: persisted.run,
        message: persisted.message,
        citations: persisted.citations,
    })
}

#[tauri::command]
pub async fn conversation_append_run_event(
    app: AppHandle,
    request: ConversationAppendRunEventRequest,
) -> Result<RunEvent, String> {
    let event = store::append_run_event(AppendRunEventInput {
        id: None,
        run_id: request.run_id,
        thread_id: request.thread_id,
        sequence: None,
        event_type: request.event_type,
        summary: request.summary,
        detail: request.detail.unwrap_or_else(|| json!({})),
        group_id: request.group_id,
        parent_event_id: request.parent_event_id,
        started_at: None,
        finished_at: None,
        status: request.status,
    })
    .map_err(|error| error.to_string())?;
    emit_conversation_projection_changed(
        &app,
        &event.thread_id,
        Some(&event.run_id),
        Some(&event.event_type),
        Some(event.sequence),
    );
    Ok(event)
}

#[tauri::command]
pub async fn conversation_load_run_trace(
    request: ConversationLoadRunTraceRequest,
) -> Result<Vec<RunEvent>, String> {
    store::load_run_events(&request.run_id).map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn conversation_list_thread_runs(
    request: ConversationListThreadRunsRequest,
) -> Result<Vec<ThreadRun>, String> {
    store::list_thread_runs(&request.thread_id).map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn conversation_list_tool_calls(
    request: ConversationListToolCallsRequest,
) -> Result<Vec<ToolCallRecord>, String> {
    store::list_tool_calls(&request.run_id).map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn conversation_build_context(
    app: AppHandle,
    request: ConversationBuildContextRequest,
) -> Result<BuiltContext, String> {
    let thread_id = request.thread_id;
    let run_id = request.run_id;
    let built = context::build_context(BuildContextInput {
        thread_id: thread_id.clone(),
        run_id: run_id.clone(),
        user_message_id: request.user_message_id,
        mode: request.mode,
        token_budget: request.token_budget,
        current_prompt: request.current_prompt,
    })
    .map_err(|error| error.to_string())?;
    emit_conversation_projection_changed(
        &app,
        &thread_id,
        Some(&run_id),
        Some("context.snapshot_recorded"),
        None,
    );
    Ok(built)
}

#[tauri::command]
pub async fn conversation_create_output(
    app: AppHandle,
    request: ConversationCreateOutputRequest,
) -> Result<ThreadOutput, String> {
    let output = store::create_thread_output(CreateThreadOutputInput {
        id: request.id,
        thread_id: request.thread_id,
        run_id: request.run_id,
        kind: request.kind,
        title: request.title,
        status: request.status,
        path: request.path,
        content: request.content.unwrap_or_else(|| json!({})),
    })
    .map_err(|error| error.to_string())?;
    emit_conversation_projection_changed(
        &app,
        &output.thread_id,
        output.run_id.as_deref(),
        Some("output.changed"),
        None,
    );
    Ok(output)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationSaveDocxDraftRequest {
    pub thread_id: String,
    pub output_id: String,
    pub expected_sha256: String,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationSaveDocxDraftResponse {
    pub path: String,
    pub warning: Option<String>,
}

/// Human recovery action: choose a destination, then copy verified retained
/// bytes. No model call, edit replay, source replacement or run completion.
#[tauri::command]
pub async fn conversation_save_docx_draft(
    app: AppHandle,
    request: ConversationSaveDocxDraftRequest,
) -> Result<Option<ConversationSaveDocxDraftResponse>, String> {
    use tauri::Manager;
    use tauri_plugin_dialog::DialogExt;
    let root = crate::storage::db::app_data_dir().ok_or("Recovery storage is unavailable")?;
    let lookup = (
        root.clone(),
        request.thread_id.clone(),
        request.output_id.clone(),
        request.expected_sha256.clone(),
    );
    let (name, directory, extension) = tauri::async_runtime::spawn_blocking(move || {
        crate::agent::document_drafts::copy_dialog_defaults(
            &lookup.0, &lookup.1, &lookup.2, &lookup.3,
        )
    })
    .await
    .map_err(|e| e.to_string())??;
    let dialog_app = app.clone();
    let directory = directory.or_else(|| app.path().download_dir().ok());
    let chosen = tauri::async_runtime::spawn_blocking(move || {
        let mut dialog = dialog_app
            .dialog()
            .file()
            .set_title("Save a recovery copy")
            .set_file_name(&name)
            .add_filter(extension.to_ascii_uppercase(), &[extension.as_str()]);
        if let Some(directory) = directory {
            dialog = dialog.set_directory(directory);
        }
        dialog.blocking_save_file()
    })
    .await
    .map_err(|e| format!("Save dialog failed: {e}"))?;
    let Some(chosen) = chosen else {
        return Ok(None);
    };
    let destination = chosen.into_path().map_err(|e| e.to_string())?;
    let thread = request.thread_id.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        crate::agent::document_drafts::save_copy(
            &root,
            &request.thread_id,
            &request.output_id,
            &request.expected_sha256,
            &destination,
        )
    })
    .await
    .map_err(|e| e.to_string())?;
    emit_conversation_projection_changed(&app, &thread, None, Some("output.changed"), None);
    result.map(|(path, warning)| Some(ConversationSaveDocxDraftResponse { path, warning }))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationExportWorkbookRequest {
    pub thread_id: String,
    pub output_id: String,
}

#[tauri::command]
pub async fn conversation_export_workbook(
    app: AppHandle,
    request: ConversationExportWorkbookRequest,
) -> Result<Option<crate::conversation::workbook_recovery::SavedWorkbook>, String> {
    use tauri::Manager;
    use tauri_plugin_dialog::DialogExt;
    let thread = request.thread_id.clone();
    let id = request.output_id.clone();
    let (name, directory) = tauri::async_runtime::spawn_blocking(move || {
        crate::conversation::workbook_recovery::dialog_defaults(&thread, &id)
    })
    .await
    .map_err(|e| e.to_string())??;
    let dialog_app = app.clone();
    let directory = directory.or_else(|| app.path().download_dir().ok());
    let chosen = tauri::async_runtime::spawn_blocking(move || {
        let mut dialog = dialog_app
            .dialog()
            .file()
            .set_title("Export a recovery copy")
            .set_file_name(&name)
            .add_filter("XLSX", &["xlsx"]);
        if let Some(directory) = directory {
            dialog = dialog.set_directory(directory);
        }
        dialog.blocking_save_file()
    })
    .await
    .map_err(|e| format!("Save dialog failed: {e}"))?;
    let Some(chosen) = chosen else {
        return Ok(None);
    };
    let destination = chosen.into_path().map_err(|e| e.to_string())?;
    let thread = request.thread_id.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        crate::conversation::workbook_recovery::save(
            &request.thread_id,
            &request.output_id,
            &destination,
        )
    })
    .await
    .map_err(|e| e.to_string())
    .and_then(|r| r);
    emit_conversation_projection_changed(&app, &thread, None, Some("output.changed"), None);
    result.map(Some)
}

#[tauri::command]
pub async fn conversation_list_outputs(
    request: ConversationListOutputsRequest,
) -> Result<Vec<ThreadOutput>, String> {
    store::list_thread_outputs(&request.thread_id).map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn conversation_list_citations(
    request: ConversationListCitationsRequest,
) -> Result<Vec<Citation>, String> {
    store::list_citations_for_message(&request.assistant_message_id)
        .map_err(|error| error.to_string())
}

/// Recover anchor projections for a saved assistant message whose original
/// run predated durable anchor citations. The model scope comes only from
/// artifacts owned by that exact run and must be unique; ambiguous or absent
/// provenance fails closed.
#[tauri::command]
pub async fn conversation_resolve_message_anchors(
    request: ConversationResolveMessageAnchorsRequest,
) -> Result<Vec<ResolvedAnswerAnchor>, String> {
    let Some(message) =
        store::get_message(&request.assistant_message_id).map_err(|error| error.to_string())?
    else {
        return Ok(Vec::new());
    };
    if message.role != "assistant" {
        return Ok(Vec::new());
    }
    let Some(run_id) = message.run_id.as_deref() else {
        return Ok(Vec::new());
    };
    let versions = crate::storage::artifact_versions::list_versions_for_task(run_id)
        .map_err(|error| error.to_string())?;
    let Some(model_id) = unique_spreadsheet_model_id(&versions) else {
        return Ok(Vec::new());
    };
    Ok(resolve_answer_anchors(
        &message.content,
        &AnswerModels {
            ids: vec![model_id],
            ..AnswerModels::default()
        },
        &EvidenceRegistry::default(),
    ))
}

#[tauri::command]
pub async fn conversation_inspect_citation(
    request: ConversationInspectCitationRequest,
) -> Result<ConversationCitationInspection, String> {
    let mut citation = store::find_citation_for_inspection(&request.citation_id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "citation not found".to_string())?;
    let mut source = store::get_source_ref(&citation.source_ref_id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "citation source not found".to_string())?;
    let original_citation_id = metadata_string(&citation.metadata, "originalCitationId");
    let gr_chunk = match (
        source.project_id.as_deref(),
        original_citation_id.as_deref(),
    ) {
        (Some(project_id), Some(citation_id)) => {
            crate::storage::gr::find_chunk_for_citation(project_id, citation_id)
                .ok()
                .flatten()
        }
        _ => None,
    };
    let encoded_excerpt = if citation.quote.trim().is_empty() {
        metadata_string(&citation.metadata, "excerpt")
            .or_else(|| metadata_string(&source.metadata, "excerpt"))
            .unwrap_or_default()
    } else {
        citation.quote.clone()
    };
    let stored_passage = metadata_string(&citation.metadata, "passageText")
        .or_else(|| metadata_string(&citation.metadata, "text"))
        .or_else(|| metadata_string(&source.metadata, "passageText"))
        .or_else(|| metadata_string(&source.metadata, "text"));
    let live_chunk_passage = gr_chunk.as_ref().map(|chunk| chunk.content.clone());
    let encoded_passage_text = match (stored_passage, live_chunk_passage) {
        (Some(stored), Some(live))
            if legacy_passage_can_expand(&stored, &encoded_excerpt, &live) =>
        {
            live
        }
        (Some(stored), _) => stored,
        (None, Some(live)) => live,
        (None, None) => encoded_excerpt.clone(),
    };
    let passage_text = crate::document_extract::decode_html_entities(&encoded_passage_text);
    let mut excerpt = crate::document_extract::decode_html_entities(&encoded_excerpt);
    citation.quote = excerpt.clone();
    citation.location_label = citation
        .location_label
        .map(|label| crate::document_extract::decode_html_entities(&label));
    source.title = crate::document_extract::decode_html_entities(&source.title);
    source.uri = crate::document_extract::decode_html_entities(&source.uri);
    let claim_text = metadata_string(&citation.metadata, "claimText")
        .map(|claim| crate::document_extract::decode_html_entities(&claim));
    if let Some(claim) = claim_text.as_deref() {
        let anchor = if source.source_type == "spreadsheet"
            && citation.metadata.get(NUMERIC_CELL_EVIDENCE_KEY).is_some()
        {
            // Reuse the finalizer's typed receipt check on immutable bytes;
            // re-running only lexical overlap would erase valid comparisons.
            EvidenceRecord::captured(
                &source.source_type,
                &source.title,
                &source.uri,
                &passage_text,
                None,
                citation.metadata.clone(),
            )
            .and_then(|record| record.resolve_for_claim(Some(claim)))
            .and_then(|record| {
                Some(EvidenceAnchor {
                    excerpt: record.excerpt,
                    source_offset_start: record.source_offset_start?,
                    source_offset_end: record.source_offset_end?,
                })
            })
        } else {
            resolve_supported_evidence_anchor(&passage_text, claim)
        };
        if let Some(anchor) = anchor {
            excerpt = anchor.excerpt.clone();
            citation.quote = anchor.excerpt;
            citation.source_offset_start = Some(anchor.source_offset_start);
            citation.source_offset_end = Some(anchor.source_offset_end);
        } else {
            // A broad or stale excerpt is not an exact claim anchor. Resolve
            // one sentence in the immutable passage or highlight nothing.
            excerpt.clear();
            citation.quote.clear();
            citation.source_offset_start = None;
            citation.source_offset_end = None;
        }
    } else if passage_text != encoded_passage_text {
        // Character offsets from an encoded legacy passage no longer index
        // the decoded text. Let the frontend locate the decoded quote.
        citation.source_offset_start = None;
        citation.source_offset_end = None;
    }
    let inspection = ConversationCitationInspection {
        claim_text,
        anchor_kind: metadata_string(&citation.metadata, "anchorKind")
            .or_else(|| metadata_string(&source.metadata, "anchorKind")),
        anchor_label: metadata_string(&citation.metadata, "anchorLabel")
            .or_else(|| metadata_string(&source.metadata, "anchorLabel"))
            .or_else(|| citation.location_label.clone()),
        page_number: metadata_i64(&citation.metadata, "pageNumber")
            .or_else(|| metadata_i64(&source.metadata, "pageNumber"))
            .or_else(|| {
                gr_chunk
                    .as_ref()
                    .and_then(|chunk| chunk.anchor.get("pageNumber")?.as_i64())
            }),
        slide_number: metadata_i64(&citation.metadata, "slideNumber")
            .or_else(|| metadata_i64(&source.metadata, "slideNumber")),
        timecode_start_seconds: metadata_f64(&citation.metadata, "timecodeStartSeconds")
            .or_else(|| metadata_f64(&source.metadata, "timecodeStartSeconds")),
        timecode_end_seconds: metadata_f64(&citation.metadata, "timecodeEndSeconds")
            .or_else(|| metadata_f64(&source.metadata, "timecodeEndSeconds")),
        bbox: metadata_bbox(&citation.metadata)
            .or_else(|| metadata_bbox(&source.metadata))
            .or_else(|| gr_chunk.as_ref().and_then(|chunk| chunk.bbox)),
        captured_at: metadata_string(&citation.metadata, "capturedAt")
            .or_else(|| metadata_string(&source.metadata, "capturedAt")),
        snapshot_hash: metadata_string(&citation.metadata, "snapshotHash")
            .or_else(|| metadata_string(&source.metadata, "snapshotHash"))
            .or_else(|| {
                gr_chunk
                    .as_ref()
                    .and_then(|chunk| chunk.source_version_hash.clone())
            }),
        citation,
        source,
        passage_text,
        excerpt,
    };
    Ok(inspection)
}

fn metadata_string(metadata: &Value, key: &str) -> Option<String> {
    metadata
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn legacy_passage_can_expand(stored: &str, excerpt: &str, live_chunk: &str) -> bool {
    let stored = normalize_citation_text(stored);
    let excerpt = normalize_citation_text(excerpt);
    let live_chunk = normalize_citation_text(live_chunk);
    !stored.is_empty() && stored == excerpt && live_chunk.contains(&stored)
}

fn normalize_citation_text(value: &str) -> String {
    crate::document_extract::decode_html_entities(value)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn metadata_i64(metadata: &Value, key: &str) -> Option<i64> {
    metadata.get(key).and_then(Value::as_i64)
}

fn metadata_f64(metadata: &Value, key: &str) -> Option<f64> {
    metadata.get(key).and_then(Value::as_f64)
}

fn metadata_bbox(metadata: &Value) -> Option<[f32; 4]> {
    let values = metadata.get("bbox")?.as_array()?;
    if values.len() != 4 {
        return None;
    }
    Some([
        values[0].as_f64()? as f32,
        values[1].as_f64()? as f32,
        values[2].as_f64()? as f32,
        values[3].as_f64()? as f32,
    ])
}

fn unique_spreadsheet_model_id(
    versions: &[crate::storage::artifact_versions::ArtifactVersionRecord],
) -> Option<String> {
    let model_ids = versions
        .iter()
        .filter_map(|version| serde_json::from_str::<Value>(&version.metadata_json).ok())
        .filter_map(|metadata| {
            metadata
                .get("spreadsheetModelId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
        })
        .collect::<HashSet<_>>();
    (model_ids.len() == 1)
        .then(|| model_ids.into_iter().next())
        .flatten()
}

fn require_thread(thread_id: &str) -> Result<ConversationThread, String> {
    store::get_thread(thread_id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("thread {thread_id} does not exist"))
}

pub(crate) fn emit_conversation_projection_changed(
    app: &AppHandle,
    thread_id: &str,
    run_id: Option<&str>,
    event_type: Option<&str>,
    sequence: Option<i64>,
) {
    let payload = ConversationLedgerEventNotification {
        thread_id: thread_id.to_string(),
        run_id: run_id.map(str::to_string),
        event_type: event_type.map(str::to_string),
        sequence,
    };
    if let Err(error) = app.emit("conversation:ledger_event_appended", payload) {
        tracing::warn!(target: "conversation", "failed to emit ledger notification: {error}");
    }
}

fn import_legacy_session_history_if_empty(
    thread: &ConversationThread,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if store::message_count(&thread.id)? > 0 {
        return Ok(());
    }

    let history = crate::storage::agent_session_history::load_history(&thread.id)?;
    let mut imported = 0_i64;
    for (index, message) in history.into_iter().enumerate() {
        let content = message.content.trim();
        if content.is_empty() {
            continue;
        }
        let role = match message.role {
            // A summary renders as the system row whatever its role: newer
            // summaries ride the user role and must not import as a bubble.
            _ if crate::agent::compactor::is_compaction_summary(&message) => "system",
            MessageRole::User => "user",
            MessageRole::Assistant => "assistant",
            MessageRole::System => continue,
            MessageRole::Tool => continue,
        };
        let created_at = thread.created_at + Duration::milliseconds(index as i64);
        store::append_message(AppendMessageInput {
            id: None,
            thread_id: thread.id.clone(),
            project_id: thread.project_id.clone(),
            parent_message_id: None,
            use_active_leaf_parent: true,
            role: role.to_string(),
            mode: thread.mode.clone(),
            content: content.to_string(),
            content_format: None,
            status: Some("complete".to_string()),
            source: "simple_loop_import".to_string(),
            created_at: Some(created_at),
            run_id: None,
            retry_of_message_id: None,
            metadata: json!({
                "importedFrom": "agent_session_history",
                "sourceSequence": index,
            }),
        })?;
        imported += 1;
    }

    if imported > 0 {
        tracing::info!(
            target: "conversation",
            "imported {imported} legacy SimpleLoop message(s) into thread {}",
            thread.id
        );
    }
    Ok(())
}

#[cfg(test)]
mod citation_compatibility_tests {
    use super::{
        legacy_passage_can_expand, unique_spreadsheet_model_id, ConversationFinalizeRunRequest,
    };
    use crate::storage::artifact_versions::ArtifactVersionRecord;

    fn version(metadata_json: &str) -> ArtifactVersionRecord {
        ArtifactVersionRecord {
            id: "version".to_string(),
            project_id: None,
            session_id: Some("session".to_string()),
            task_id: Some("run".to_string()),
            surface: "workroom".to_string(),
            artifact_type: "xlsx".to_string(),
            version_type: "draft".to_string(),
            title: "Model.xlsx".to_string(),
            path: "/tmp/Model.xlsx".to_string(),
            source_path: None,
            version_number: None,
            file_size: None,
            content_hash: None,
            preview_text: None,
            thumbnail_path: None,
            metadata_json: metadata_json.to_string(),
            created_at: 0,
        }
    }

    #[test]
    fn legacy_quote_expands_only_when_the_indexed_chunk_still_contains_it() {
        let quote = "Depth is a ratio: interface surface divided by implementation power.";
        let chunk = format!("Opening sentence. {quote} Closing sentence.");
        assert!(legacy_passage_can_expand(quote, quote, &chunk));
        assert!(!legacy_passage_can_expand(
            quote,
            quote,
            "This chunk was replaced with unrelated content."
        ));
        assert!(!legacy_passage_can_expand(&chunk, quote, &chunk));
    }

    #[test]
    fn run_artifacts_provide_scope_only_for_one_unique_spreadsheet_model() {
        let same_model = vec![
            version(r#"{"spreadsheetModelId":"sheet_model_one"}"#),
            version(r#"{"spreadsheetModelId":"sheet_model_one","changeType":"modified"}"#),
            version("{not-json"),
        ];
        assert_eq!(
            unique_spreadsheet_model_id(&same_model).as_deref(),
            Some("sheet_model_one")
        );

        let ambiguous = vec![
            version(r#"{"spreadsheetModelId":"sheet_model_one"}"#),
            version(r#"{"spreadsheetModelId":"sheet_model_two"}"#),
        ];
        assert_eq!(unique_spreadsheet_model_id(&ambiguous), None);
        assert_eq!(unique_spreadsheet_model_id(&[version("{}")]), None);
    }

    #[test]
    fn finalize_run_request_uses_the_frontend_camel_case_contract() {
        let request: ConversationFinalizeRunRequest = serde_json::from_value(serde_json::json!({
            "runId": "run-1",
            "status": "complete",
            "message": { "content": "Done", "metadata": { "outputKind": "answer" } },
            "citations": [],
            "errorCode": null,
            "errorMessage": null
        }))
        .expect("frontend finalize request should deserialize");

        assert_eq!(request.run_id, "run-1");
        assert_eq!(request.message.expect("message").content, "Done");
    }
}
