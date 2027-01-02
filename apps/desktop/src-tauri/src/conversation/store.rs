use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::error::Error;
use uuid::Uuid;

use super::ledger::{self, LedgerActor, LedgerEventType, NewLedgerEvent};
use super::ledger_payloads::{
    self, MessageAppendedPayload, RunActivityPayload, RunStartedPayload, ThreadOutputPayload,
};
use super::projection::{self, ProjectionRebuildReport};
use crate::agent::evidence::{stable_digest, strip_resolved_citation_markers, EvidenceRecord};
use crate::storage::db::with_db;

type StoreResult<T> = Result<T, Box<dyn Error + Send + Sync>>;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ConversationThread {
    pub id: String,
    pub project_id: Option<String>,
    pub title: String,
    pub mode: String,
    pub pinned: bool,
    pub sort_order: f64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub archived_at: Option<DateTime<Utc>>,
    pub active_branch_id: Option<String>,
    pub active_leaf_message_id: Option<String>,
    pub last_run_id: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectThreadListing {
    pub project_id: Option<String>,
    /// A failed scope stays distinguishable from a project with no chats.
    pub threads: Option<Vec<ConversationThread>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ThreadMessage {
    pub id: String,
    pub thread_id: String,
    pub project_id: Option<String>,
    pub branch_id: Option<String>,
    pub parent_message_id: Option<String>,
    pub role: String,
    pub mode: String,
    pub content: String,
    pub content_format: String,
    pub status: String,
    pub source: String,
    pub created_at: DateTime<Utc>,
    pub run_id: Option<String>,
    pub retry_of_message_id: Option<String>,
    pub metadata: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ThreadRun {
    pub id: String,
    pub thread_id: String,
    pub project_id: Option<String>,
    pub branch_id: Option<String>,
    pub user_message_id: String,
    pub assistant_message_id: Option<String>,
    pub mode: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub status: String,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub duration_ms: Option<i64>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub retry_of_run_id: Option<String>,
    pub context_snapshot_id: Option<String>,
    pub metadata: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RunEvent {
    pub id: String,
    pub run_id: String,
    pub thread_id: String,
    pub branch_id: Option<String>,
    pub sequence: i64,
    pub event_type: String,
    pub summary: String,
    pub detail: Value,
    pub group_id: Option<String>,
    pub parent_event_id: Option<String>,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ContextSnapshot {
    pub id: String,
    pub thread_id: String,
    pub branch_id: Option<String>,
    pub run_id: String,
    pub created_at: DateTime<Utc>,
    pub strategy: String,
    pub token_budget: Option<i64>,
    pub messages: Value,
    pub sources: Value,
    pub omitted: Value,
    pub summary: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ThreadOutput {
    pub id: String,
    pub thread_id: String,
    pub branch_id: Option<String>,
    pub run_id: Option<String>,
    pub kind: String,
    pub title: String,
    pub status: String,
    pub path: Option<String>,
    pub content: Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallRecord {
    pub id: String,
    pub run_id: String,
    pub event_id: String,
    pub tool_name: String,
    pub status: String,
    pub input_summary: String,
    pub input_json: Value,
    pub output_summary: Option<String>,
    pub output_json: Option<Value>,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SourceRef {
    pub id: String,
    pub project_id: Option<String>,
    pub thread_id: Option<String>,
    pub source_type: String,
    pub title: String,
    pub uri: String,
    pub trusted_state: String,
    pub metadata: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Citation {
    pub id: String,
    pub run_id: String,
    pub branch_id: Option<String>,
    pub assistant_message_id: String,
    pub source_ref_id: String,
    pub display_number: i64,
    pub quote: String,
    pub location_label: Option<String>,
    pub source_offset_start: Option<i64>,
    pub source_offset_end: Option<i64>,
    pub metadata: Value,
}

#[derive(Debug, Clone)]
pub struct EnsureThreadInput {
    pub id: String,
    pub project_id: Option<String>,
    pub title: Option<String>,
    pub mode: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CreateThreadInput {
    pub project_id: Option<String>,
    pub title: Option<String>,
    pub mode: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ForkThreadInput {
    pub thread_id: String,
    pub target_thread_id: Option<String>,
    pub from_message_id: Option<String>,
    pub from_message_sequence: Option<i64>,
    pub title: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CompactThreadInput {
    pub thread_id: String,
    pub through_message_id: String,
    pub summary: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AppendMessageInput {
    pub id: Option<String>,
    pub thread_id: String,
    pub project_id: Option<String>,
    pub parent_message_id: Option<String>,
    pub use_active_leaf_parent: bool,
    pub role: String,
    pub mode: String,
    pub content: String,
    pub content_format: Option<String>,
    pub status: Option<String>,
    pub source: String,
    pub created_at: Option<DateTime<Utc>>,
    pub run_id: Option<String>,
    pub retry_of_message_id: Option<String>,
    pub metadata: Value,
}

#[derive(Debug, Clone)]
pub struct RecordMessageEventInput {
    pub id: Option<String>,
    pub thread_id: String,
    pub message_id: String,
    pub event_type: String,
    pub part_id: Option<String>,
    pub sequence: Option<i64>,
    pub content_delta: Option<String>,
    pub content: Option<String>,
    pub status: Option<String>,
    pub error_message: Option<String>,
    pub metadata: Value,
}

#[derive(Debug, Clone)]
pub struct RecordBranchSummaryInput {
    pub id: Option<String>,
    pub thread_id: String,
    pub branch_id: String,
    pub summary: String,
    pub title: Option<String>,
    pub metadata: Value,
}

#[derive(Debug, Clone)]
pub struct StartRunInput {
    pub id: Option<String>,
    pub thread_id: String,
    pub project_id: Option<String>,
    pub user_message_id: String,
    pub mode: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub retry_of_run_id: Option<String>,
    pub metadata: Value,
}

#[derive(Debug, Clone)]
pub struct FinishRunInput {
    pub run_id: String,
    pub status: String,
    pub assistant_message_id: Option<String>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
pub struct TerminalAssistantMessage {
    pub content: String,
    pub metadata: Value,
}

#[derive(Debug, Clone)]
pub struct PersistRunTerminalInput {
    pub run_id: String,
    pub status: String,
    pub message: Option<TerminalAssistantMessage>,
    pub citations: Vec<EvidenceRecord>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AppendRunEventInput {
    pub id: Option<String>,
    pub run_id: String,
    pub thread_id: String,
    pub sequence: Option<i64>,
    pub event_type: String,
    pub summary: String,
    pub detail: Value,
    pub group_id: Option<String>,
    pub parent_event_id: Option<String>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub status: Option<String>,
}

#[derive(Debug, Clone)]
pub struct RecordContextSnapshotInput {
    pub id: Option<String>,
    pub thread_id: String,
    pub run_id: String,
    pub strategy: String,
    pub token_budget: Option<i64>,
    pub messages: Value,
    pub sources: Value,
    pub omitted: Value,
    pub summary: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CreateThreadOutputInput {
    pub id: Option<String>,
    pub thread_id: String,
    pub run_id: Option<String>,
    pub kind: String,
    pub title: String,
    pub status: Option<String>,
    pub path: Option<String>,
    pub content: Value,
}

#[derive(Debug, Clone)]
pub struct RecordToolCallInput {
    pub id: Option<String>,
    pub run_id: String,
    pub event_id: String,
    pub tool_name: String,
    pub status: String,
    /// `None` means this lifecycle phase carries no input information
    /// (finish/result events only know the output); the projection keeps
    /// whatever an earlier phase of the same call recorded.
    pub input_summary: Option<String>,
    pub input_json: Option<Value>,
    pub output_summary: Option<String>,
    pub output_json: Option<Value>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
pub struct AddSourceRefInput {
    pub id: Option<String>,
    pub project_id: Option<String>,
    pub thread_id: Option<String>,
    pub source_type: String,
    pub title: String,
    pub uri: String,
    pub trusted_state: String,
    pub metadata: Value,
}

#[derive(Debug, Clone)]
pub struct AddCitationInput {
    pub id: Option<String>,
    pub run_id: String,
    pub assistant_message_id: String,
    pub source_ref_id: String,
    pub quote: String,
    pub location_label: Option<String>,
    pub source_offset_start: Option<i64>,
    pub source_offset_end: Option<i64>,
    pub metadata: Value,
}

#[derive(Debug, Clone)]
pub struct SetThreadModeInput {
    pub thread_id: String,
    pub mode: String,
}

#[derive(Debug, Clone)]
pub struct ThreadSelection {
    pub thread: ConversationThread,
    pub messages: Vec<ThreadMessage>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersistedFinalAnswer {
    pub message_id: String,
    pub thread_id: String,
    pub run_id: String,
    pub citations_persisted: bool,
}

#[derive(Debug, Clone)]
pub struct PersistedRunTerminal {
    pub run: ThreadRun,
    pub message: Option<ThreadMessage>,
    pub citations: Vec<Citation>,
    pub changed: bool,
}

pub fn ensure_thread(input: EnsureThreadInput) -> StoreResult<ConversationThread> {
    with_db(|conn| ensure_thread_conn(conn, input))
}

pub fn create_thread(input: CreateThreadInput) -> StoreResult<ConversationThread> {
    with_db(|conn| create_thread_conn(conn, input))
}

pub fn list_threads(
    project_id: Option<&str>,
    mode: Option<&str>,
) -> StoreResult<Vec<ConversationThread>> {
    with_db(|conn| list_threads_conn(conn, project_id, mode))
}

pub fn list_threads_for_projects(
    project_ids: &[Option<String>],
) -> StoreResult<Vec<ProjectThreadListing>> {
    with_db(|conn| list_threads_for_projects_conn(conn, project_ids))
}

pub fn get_thread(thread_id: &str) -> StoreResult<Option<ConversationThread>> {
    with_db(|conn| get_thread_conn(conn, thread_id))
}

pub fn select_thread(thread_id: &str, limit: Option<i64>) -> StoreResult<ThreadSelection> {
    with_db(|conn| select_thread_conn(conn, thread_id, limit))
}

pub fn rename_thread(thread_id: &str, title: &str) -> StoreResult<ConversationThread> {
    with_db(|conn| rename_thread_conn(conn, thread_id, title))
}

pub fn set_thread_pinned(thread_id: &str, pinned: bool) -> StoreResult<ConversationThread> {
    with_db(|conn| set_thread_pinned_conn(conn, thread_id, pinned))
}

pub fn set_thread_sort_order(thread_id: &str, sort_order: f64) -> StoreResult<ConversationThread> {
    with_db(|conn| set_thread_sort_order_conn(conn, thread_id, sort_order))
}

pub fn set_thread_mode(input: SetThreadModeInput) -> StoreResult<ConversationThread> {
    with_db(|conn| set_thread_mode_conn(conn, input))
}

pub fn set_active_leaf_message(
    thread_id: &str,
    message_id: &str,
) -> StoreResult<ConversationThread> {
    with_db(|conn| set_active_leaf_message_conn(conn, thread_id, message_id))
}

pub fn archive_thread(thread_id: &str) -> StoreResult<ConversationThread> {
    with_db(|conn| archive_thread_conn(conn, thread_id))
}

pub fn delete_thread(thread_id: &str) -> StoreResult<ConversationThread> {
    with_db(|conn| {
        delete_thread_conn(
            conn,
            thread_id,
            crate::storage::db::app_data_dir().as_deref(),
        )
    })
}

pub fn fork_thread(input: ForkThreadInput) -> StoreResult<ConversationThread> {
    with_db(|conn| fork_thread_conn(conn, input))
}

pub fn compact_thread(input: CompactThreadInput) -> StoreResult<ThreadMessage> {
    with_db(|conn| compact_thread_conn(conn, input))
}

pub fn load_active_branch(thread_id: &str, limit: Option<i64>) -> StoreResult<Vec<ThreadMessage>> {
    with_db(|conn| load_active_branch_conn(conn, thread_id, limit))
}

pub fn load_message_branch(
    thread_id: &str,
    leaf_message_id: &str,
    limit: Option<i64>,
) -> StoreResult<Vec<ThreadMessage>> {
    with_db(|conn| load_message_branch_conn(conn, thread_id, leaf_message_id, limit))
}

pub fn load_message_branch_before(
    thread_id: &str,
    before_message_id: &str,
    limit: Option<i64>,
) -> StoreResult<Vec<ThreadMessage>> {
    with_db(|conn| load_message_branch_before_conn(conn, thread_id, before_message_id, limit))
}

pub fn append_message(input: AppendMessageInput) -> StoreResult<ThreadMessage> {
    with_db(|conn| append_message_conn(conn, input))
}

pub fn message_count(thread_id: &str) -> StoreResult<i64> {
    with_db(|conn| message_count_conn(conn, thread_id))
}

pub fn get_message(message_id: &str) -> StoreResult<Option<ThreadMessage>> {
    with_db(|conn| get_message_conn(conn, message_id))
}

pub fn start_run(input: StartRunInput) -> StoreResult<ThreadRun> {
    with_db(|conn| start_run_conn(conn, input))
}

pub fn finish_run(input: FinishRunInput) -> StoreResult<ThreadRun> {
    with_db(|conn| finish_run_conn(conn, input))
}

pub fn list_thread_runs(thread_id: &str) -> StoreResult<Vec<ThreadRun>> {
    with_db(|conn| list_thread_runs_conn(conn, thread_id))
}

pub fn get_run(run_id: &str) -> StoreResult<Option<ThreadRun>> {
    with_db(|conn| get_run_conn(conn, run_id))
}

// Reserve the writer before reading the run and its next activity sequence.
// Otherwise concurrent writers could choose the same position before either
// starts the nested ledger/projection savepoints.
pub(crate) fn with_activity_write<T>(
    operation: impl FnOnce(&rusqlite::Connection) -> StoreResult<T>,
) -> StoreResult<T> {
    with_db(|conn| ledger::with_conversation_savepoint(conn, || operation(conn)))
}

pub fn append_run_event(input: AppendRunEventInput) -> StoreResult<RunEvent> {
    with_activity_write(|conn| append_run_event_conn(conn, input))
}

pub fn load_run_events(run_id: &str) -> StoreResult<Vec<RunEvent>> {
    with_db(|conn| load_run_events_conn(conn, run_id))
}

pub fn record_context_snapshot(input: RecordContextSnapshotInput) -> StoreResult<ContextSnapshot> {
    with_db(|conn| record_context_snapshot_conn(conn, input))
}

pub fn create_thread_output(input: CreateThreadOutputInput) -> StoreResult<ThreadOutput> {
    with_db(|conn| create_thread_output_conn(conn, input))
}

pub fn get_thread_output(output_id: &str) -> StoreResult<Option<ThreadOutput>> {
    with_db(|conn| get_thread_output_conn(conn, output_id))
}

pub fn list_thread_outputs(thread_id: &str) -> StoreResult<Vec<ThreadOutput>> {
    with_db(|conn| list_thread_outputs_conn(conn, thread_id))
}

pub fn record_tool_call(input: RecordToolCallInput) -> StoreResult<ToolCallRecord> {
    with_activity_write(|conn| record_tool_call_conn(conn, input))
}

pub fn list_tool_calls(run_id: &str) -> StoreResult<Vec<ToolCallRecord>> {
    with_db(|conn| list_tool_calls_conn(conn, run_id))
}

pub fn add_source_ref(input: AddSourceRefInput) -> StoreResult<SourceRef> {
    with_db(|conn| add_source_ref_conn(conn, input))
}

pub fn list_source_refs(
    project_id: Option<&str>,
    thread_id: Option<&str>,
) -> StoreResult<Vec<SourceRef>> {
    with_db(|conn| list_source_refs_conn(conn, project_id, thread_id))
}

pub fn get_source_ref(source_ref_id: &str) -> StoreResult<Option<SourceRef>> {
    with_db(|conn| get_source_ref_conn(conn, source_ref_id))
}

pub fn add_citation(input: AddCitationInput) -> StoreResult<Citation> {
    with_db(|conn| add_citation_conn(conn, input))
}

pub fn find_citation_for_inspection(citation_id: &str) -> StoreResult<Option<Citation>> {
    with_db(|conn| find_citation_for_inspection_conn(conn, citation_id))
}

pub fn list_citations_for_message(message_id: &str) -> StoreResult<Vec<Citation>> {
    with_db(|conn| list_citations_for_message_conn(conn, message_id))
}

/// Atomically persist the optional terminal assistant message, its resolved
/// citations, and the run's final state. Callers describe the outcome; this
/// boundary owns the ordering, idempotency, and rollback protocol.
pub fn persist_run_terminal(input: PersistRunTerminalInput) -> StoreResult<PersistedRunTerminal> {
    with_db(|conn| persist_run_terminal_conn(conn, input))
}

/// Persist an assistant answer, its resolved citations, and the terminal run
/// state as one durable unit. If citation persistence fails, the marked
/// answer is rolled back and retried without citation markers.
pub fn persist_final_answer(
    thread_id: &str,
    run_id: &str,
    content: &str,
    citations: &[EvidenceRecord],
) -> StoreResult<PersistedFinalAnswer> {
    with_db(|conn| persist_final_answer_conn(conn, thread_id, run_id, content, citations))
}

fn persist_final_answer_conn(
    conn: &rusqlite::Connection,
    thread_id: &str,
    run_id: &str,
    content: &str,
    citations: &[EvidenceRecord],
) -> StoreResult<PersistedFinalAnswer> {
    let run = get_run_conn(conn, run_id)?.ok_or_else(|| format!("run {run_id} does not exist"))?;
    if run.thread_id != thread_id {
        return Err(format!("run {run_id} does not belong to thread {thread_id}").into());
    }
    let persisted = persist_run_terminal_conn(
        conn,
        PersistRunTerminalInput {
            run_id: run_id.to_string(),
            status: "complete".to_string(),
            message: Some(TerminalAssistantMessage {
                content: content.to_string(),
                metadata: json!({}),
            }),
            citations: citations.to_vec(),
            error_code: None,
            error_message: None,
        },
    )?;
    let message = persisted
        .message
        .ok_or_else(|| format!("completed run {run_id} has no assistant message"))?;
    Ok(PersistedFinalAnswer {
        message_id: message.id,
        thread_id: persisted.run.thread_id,
        run_id: persisted.run.id,
        citations_persisted: !persisted.citations.is_empty(),
    })
}

fn persist_run_terminal_conn(
    conn: &rusqlite::Connection,
    mut input: PersistRunTerminalInput,
) -> StoreResult<PersistedRunTerminal> {
    if !matches!(input.status.as_str(), "complete" | "failed" | "cancelled") {
        return Err(format!("unsupported terminal run status '{}'", input.status).into());
    }
    if !input.citations.is_empty() && input.message.is_none() {
        return Err("terminal citations require an assistant message".into());
    }
    // Citations establish provenance, not task completion. A partial
    // handoff may retain its evidence while the run remains failed.

    repair_thread_projection_for_run_conn(conn, &input.run_id)?;
    let existing = get_run_conn(conn, &input.run_id)?
        .ok_or_else(|| format!("run {} does not exist", input.run_id))?;
    if existing.status != "running" {
        return persisted_terminal_state_conn(conn, existing);
    }
    let thread = get_thread_conn(conn, &existing.thread_id)?
        .ok_or_else(|| format!("thread {} does not exist", existing.thread_id))?;

    let attempt = persist_run_terminal_atomic_conn(conn, &thread, &input);
    match attempt {
        Ok(persisted) => Ok(persisted),
        Err(error) if !input.citations.is_empty() => {
            tracing::warn!(
                target: "conversation_store",
                "failed to persist final answer citations for run {}; retrying without markers: {error}",
                input.run_id
            );
            if let Some(message) = input.message.as_mut() {
                message.content =
                    strip_resolved_citation_markers(&message.content, input.citations.len());
            }
            input.citations.clear();
            persist_run_terminal_atomic_conn(conn, &thread, &input)
        }
        Err(error) => Err(error),
    }
}

fn persisted_terminal_state_conn(
    conn: &rusqlite::Connection,
    run: ThreadRun,
) -> StoreResult<PersistedRunTerminal> {
    let message = match run.assistant_message_id.as_deref() {
        Some(message_id) => get_message_conn(conn, message_id)?,
        None => None,
    };
    let citations = match message.as_ref() {
        Some(message) => list_citations_for_message_conn(conn, &message.id)?,
        None => Vec::new(),
    };
    Ok(PersistedRunTerminal {
        run,
        message,
        citations,
        changed: false,
    })
}

fn persist_run_terminal_atomic_conn(
    conn: &rusqlite::Connection,
    thread: &ConversationThread,
    input: &PersistRunTerminalInput,
) -> StoreResult<PersistedRunTerminal> {
    ledger::with_conversation_savepoint(conn, || {
        persist_run_terminal_records_conn(conn, thread, input)
    })
}

fn persist_run_terminal_records_conn(
    conn: &rusqlite::Connection,
    thread: &ConversationThread,
    input: &PersistRunTerminalInput,
) -> StoreResult<PersistedRunTerminal> {
    let message = input
        .message
        .as_ref()
        .map(|terminal| {
            append_message_conn(
                conn,
                AppendMessageInput {
                    id: None,
                    thread_id: thread.id.clone(),
                    project_id: thread.project_id.clone(),
                    parent_message_id: None,
                    use_active_leaf_parent: true,
                    role: "assistant".to_string(),
                    mode: thread.mode.clone(),
                    content: terminal.content.clone(),
                    content_format: None,
                    status: Some(input.status.clone()),
                    source: "agent".to_string(),
                    created_at: None,
                    run_id: Some(input.run_id.clone()),
                    retry_of_message_id: None,
                    metadata: terminal.metadata.clone(),
                },
            )
        })
        .transpose()?;
    if let Some(message) = message.as_ref() {
        persist_resolved_citations_conn(
            conn,
            thread,
            &input.run_id,
            &message.id,
            &input.citations,
        )?;
    }
    let run = finish_run_conn(
        conn,
        FinishRunInput {
            run_id: input.run_id.clone(),
            status: input.status.clone(),
            assistant_message_id: message.as_ref().map(|message| message.id.clone()),
            error_code: input.error_code.clone(),
            error_message: input.error_message.clone(),
            finished_at: None,
        },
    )?;
    let citations = match message.as_ref() {
        Some(message) => list_citations_for_message_conn(conn, &message.id)?,
        None => Vec::new(),
    };
    Ok(PersistedRunTerminal {
        run,
        message,
        citations,
        changed: true,
    })
}

fn persist_resolved_citations_conn(
    conn: &rusqlite::Connection,
    thread: &ConversationThread,
    run_id: &str,
    assistant_message_id: &str,
    citations: &[EvidenceRecord],
) -> StoreResult<()> {
    for evidence in citations {
        let source_uri = source_uri_for_evidence(evidence);
        let has_retrieval_anchor = source_uri != evidence.location;
        let snapshot_hash = evidence
            .metadata
            .get("snapshotHash")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| stable_digest(&evidence.passage_text));
        let source_ref_id = format!(
            "src_{}",
            stable_digest(&format!(
                "{}:{}:{}:{}",
                thread.id, evidence.source_type, source_uri, snapshot_hash
            ))
        );
        let mut source_metadata = evidence.metadata.as_object().cloned().unwrap_or_default();
        if has_retrieval_anchor {
            source_metadata.insert(
                "retrievalLocation".to_string(),
                Value::String(evidence.location.clone()),
            );
        }
        source_metadata.insert(
            "sourceId".to_string(),
            Value::String(evidence.source_id.clone()),
        );
        source_metadata.insert(
            "passageText".to_string(),
            Value::String(evidence.passage_text.clone()),
        );
        source_metadata.insert("snapshotHash".to_string(), Value::String(snapshot_hash));
        let source = add_source_ref_conn(
            conn,
            AddSourceRefInput {
                id: Some(source_ref_id),
                project_id: thread.project_id.clone(),
                thread_id: Some(thread.id.clone()),
                source_type: evidence.source_type.clone(),
                title: evidence.source_title.clone(),
                uri: source_uri,
                trusted_state: "captured".to_string(),
                metadata: Value::Object(source_metadata),
            },
        )
        .map_err(|error| format!("failed to persist citation source {}: {error}", evidence.id))?;

        let mut citation_metadata = evidence.metadata.as_object().cloned().unwrap_or_default();
        if has_retrieval_anchor && citation_metadata.get("retrievalLocation").is_none() {
            citation_metadata.insert(
                "retrievalLocation".to_string(),
                Value::String(evidence.location.clone()),
            );
        }
        let original_citation_id = citation_metadata
            .get("registryEvidenceId")
            .and_then(Value::as_str)
            .unwrap_or(&evidence.id)
            .to_string();
        citation_metadata
            .entry("originalCitationId".to_string())
            .or_insert_with(|| Value::String(original_citation_id));
        citation_metadata.insert(
            "sourceId".to_string(),
            Value::String(evidence.source_id.clone()),
        );
        citation_metadata.insert(
            "sourceTitle".to_string(),
            Value::String(evidence.source_title.clone()),
        );
        citation_metadata.insert(
            "sourceType".to_string(),
            Value::String(evidence.source_type.clone()),
        );
        citation_metadata.insert(
            "passageText".to_string(),
            Value::String(evidence.passage_text.clone()),
        );
        // Explicit answer-anchor kinds (`cell`, `val`, `range`, ...) are
        // renderer-facing. Preserve them instead of replacing them with the
        // broader EvidenceRecord classification.
        citation_metadata
            .entry("anchorKind".to_string())
            .or_insert_with(|| serde_json::to_value(&evidence.anchor_kind).unwrap_or(Value::Null));
        citation_metadata.insert(
            "anchorLabel".to_string(),
            serde_json::to_value(&evidence.anchor_label).unwrap_or(Value::Null),
        );
        citation_metadata.insert(
            "pageNumber".to_string(),
            serde_json::to_value(evidence.page_number).unwrap_or(Value::Null),
        );
        citation_metadata.insert(
            "slideNumber".to_string(),
            serde_json::to_value(evidence.slide_number).unwrap_or(Value::Null),
        );
        citation_metadata.insert(
            "timecodeStartSeconds".to_string(),
            serde_json::to_value(evidence.timecode_start_seconds).unwrap_or(Value::Null),
        );
        citation_metadata.insert(
            "timecodeEndSeconds".to_string(),
            serde_json::to_value(evidence.timecode_end_seconds).unwrap_or(Value::Null),
        );
        citation_metadata.insert(
            "bbox".to_string(),
            serde_json::to_value(evidence.bbox).unwrap_or(Value::Null),
        );
        add_citation_conn(
            conn,
            AddCitationInput {
                id: Some(format!(
                    "cite_{}",
                    stable_digest(&format!("{run_id}:{}", evidence.id))
                )),
                run_id: run_id.to_string(),
                assistant_message_id: assistant_message_id.to_string(),
                source_ref_id: source.id,
                quote: evidence.excerpt.clone(),
                location_label: evidence
                    .anchor_label
                    .clone()
                    .or_else(|| Some(evidence.location.clone())),
                source_offset_start: evidence.source_offset_start,
                source_offset_end: evidence.source_offset_end,
                metadata: Value::Object(citation_metadata),
            },
        )
        .map_err(|error| {
            format!(
                "failed to persist resolved citation {}: {error}",
                evidence.id
            )
        })?;
    }
    Ok(())
}

fn source_uri_for_evidence(evidence: &EvidenceRecord) -> String {
    if matches!(evidence.source_type.as_str(), "gr" | "knowledge") {
        crate::storage::gr::citation_source_locator(&evidence.location)
    } else {
        evidence.location.clone()
    }
}

fn ensure_thread_conn(
    conn: &rusqlite::Connection,
    input: EnsureThreadInput,
) -> StoreResult<ConversationThread> {
    let thread_id = clean_required(&input.id, "thread_id")?;
    repair_thread_projection_conn(conn, &thread_id)?;
    let requested_title = clean_optional(input.title);
    let mode = clean_optional(input.mode).unwrap_or_else(|| "work".to_string());
    let now = Utc::now();

    if let Some(existing) = get_thread_conn(conn, &thread_id)? {
        if existing.project_id != input.project_id {
            return Err(format!(
                "thread {} belongs to project {:?}, not {:?}",
                existing.id, existing.project_id, input.project_id
            )
            .into());
        }
        // An existing thread keeps its title unless one is given, and its
        // mode always. Ensuring an intact thread is a READ (every task
        // activation restores its mode through here): it records an event
        // only when it repairs the branch or syncs a renamed title.
        let title = requested_title.unwrap_or_else(|| existing.title.clone());
        let active_branch_missing = match existing.active_branch_id.as_deref() {
            Some(branch_id) => ledger::get_branch_conn(conn, branch_id)?.is_none(),
            None => true,
        };
        if !active_branch_missing && title == existing.title {
            return Ok(existing);
        }
        return ledger::with_conversation_savepoint(conn, || {
            let branch_id = existing
                .active_branch_id
                .clone()
                .unwrap_or_else(|| ledger::default_branch_id(&thread_id));
            ledger::append_event_conn(
                conn,
                NewLedgerEvent {
                    id: None,
                    thread_id: thread_id.clone(),
                    branch_id: if active_branch_missing {
                        None
                    } else {
                        existing.active_branch_id.clone()
                    },
                    run_id: None,
                    parent_event_id: None,
                    causal_event_id: None,
                    event_type: LedgerEventType::ThreadEnsured,
                    actor: LedgerActor::System,
                    status: Some("active".to_string()),
                    occurred_at: Some(now),
                    payload: json!({
                        "threadId": thread_id,
                        "projectId": existing.project_id,
                        "title": title,
                        "mode": existing.mode,
                        "pinned": existing.pinned,
                        "sortOrder": existing.sort_order,
                        "createdAt": existing.created_at,
                        "updatedAt": now,
                        "archivedAt": existing.archived_at,
                        "activeBranchId": branch_id,
                        "activeLeafMessageId": existing.active_leaf_message_id,
                        "lastRunId": existing.last_run_id,
                    }),
                },
            )?;
            repair_thread_projection_conn(conn, &thread_id)?;
            if active_branch_missing {
                ledger::append_event_conn(
                    conn,
                    NewLedgerEvent {
                        id: Some(format!("evt_branch_created_{branch_id}")),
                        thread_id: thread_id.clone(),
                        branch_id: Some(branch_id.clone()),
                        run_id: None,
                        parent_event_id: None,
                        causal_event_id: None,
                        event_type: LedgerEventType::BranchCreated,
                        actor: LedgerActor::System,
                        status: Some("active".to_string()),
                        occurred_at: Some(now),
                        payload: json!({
                            "branchId": branch_id,
                            "threadId": thread_id,
                            "parentBranchId": null,
                            "rootMessageId": null,
                            "forkedFromMessageId": null,
                            "activeLeafMessageId": existing.active_leaf_message_id,
                            "title": "Default",
                            "status": "active",
                            "createdAt": now,
                            "updatedAt": now,
                            "archivedAt": null,
                            "metadata": {},
                        }),
                    },
                )?;
                repair_thread_projection_conn(conn, &thread_id)?;
            }
            get_thread_conn(conn, &thread_id)?.ok_or_else(|| "thread disappeared".into())
        });
    }

    let title = requested_title.unwrap_or_else(|| "New thread".to_string());
    ledger::with_conversation_savepoint(conn, || {
        let branch_id = ledger::default_branch_id(&thread_id);
        ledger::append_event_conn(
            conn,
            NewLedgerEvent {
                id: Some(format!("evt_thread_created_{thread_id}")),
                thread_id: thread_id.clone(),
                branch_id: None,
                run_id: None,
                parent_event_id: None,
                causal_event_id: None,
                event_type: LedgerEventType::ThreadCreated,
                actor: LedgerActor::System,
                status: Some("active".to_string()),
                occurred_at: Some(now),
                payload: json!({
                    "threadId": thread_id,
                    "projectId": input.project_id,
                    "title": title,
                    "mode": mode,
                    "pinned": false,
                    "sortOrder": now.timestamp_millis() as f64,
                    "createdAt": now,
                    "updatedAt": now,
                    "archivedAt": null,
                    "activeBranchId": branch_id,
                    "activeLeafMessageId": null,
                    "lastRunId": null,
                }),
            },
        )?;
        repair_thread_projection_conn(conn, &thread_id)?;
        ledger::append_event_conn(
            conn,
            NewLedgerEvent {
                id: Some(format!("evt_branch_created_{branch_id}")),
                thread_id: thread_id.clone(),
                branch_id: Some(branch_id.clone()),
                run_id: None,
                parent_event_id: None,
                causal_event_id: None,
                event_type: LedgerEventType::BranchCreated,
                actor: LedgerActor::System,
                status: Some("active".to_string()),
                occurred_at: Some(now),
                payload: json!({
                    "branchId": branch_id.clone(),
                    "threadId": thread_id,
                    "parentBranchId": null,
                    "rootMessageId": null,
                    "forkedFromMessageId": null,
                    "activeLeafMessageId": null,
                    "title": "Default",
                    "status": "active",
                    "createdAt": now,
                    "updatedAt": now,
                    "archivedAt": null,
                    "metadata": {},
                }),
            },
        )?;
        repair_thread_projection_conn(conn, &thread_id)?;
        get_thread_conn(conn, &thread_id)?.ok_or_else(|| "thread insert failed".into())
    })
}

fn create_thread_conn(
    conn: &rusqlite::Connection,
    input: CreateThreadInput,
) -> StoreResult<ConversationThread> {
    ensure_thread_conn(
        conn,
        EnsureThreadInput {
            id: format!("thread_{}", Uuid::new_v4()),
            project_id: input.project_id,
            title: input.title,
            mode: input.mode,
        },
    )
}

pub(crate) fn repair_thread_projection_conn(
    conn: &rusqlite::Connection,
    thread_id: &str,
) -> StoreResult<Option<ProjectionRebuildReport>> {
    let thread_id = clean_required(thread_id, "thread_id")?;
    let latest_sequence: Option<i64> = conn.query_row(
        "SELECT MAX(sequence) FROM conversation_ledger_events WHERE thread_id = ?1",
        [&thread_id],
        |row| row.get(0),
    )?;
    let Some(latest_sequence) = latest_sequence else {
        return Ok(None);
    };

    // Fast path: defensive triggers delete the stamp on out-of-band ledger
    // or projected-table writes, so a stamp matching the
    // ledger head proves the projection is current and the replay can be
    // skipped. Ok(None) means "no rebuild was needed", same as the
    // no-events case above.
    let applied_sequence: Option<i64> = conn
        .query_row(
            "SELECT last_ledger_sequence FROM conversation_projection_state WHERE thread_id = ?1",
            [&thread_id],
            |row| row.get(0),
        )
        .optional()?;
    if applied_sequence == Some(latest_sequence) {
        return Ok(None);
    }

    // Catch up incrementally when the stamp survives.
    //
    // Canonical ledger appends atomically preserve the prior applied
    // watermark across the defensive INSERT trigger. Projection updates
    // stamp their new watermark last. Replaying the full history on every
    // event made long runs quadratic under the database lock. Missing
    // stamps still require a rebuild for new or externally changed state.
    if projection::advance_thread_projection_conn(conn, &thread_id, applied_sequence)? {
        return Ok(None);
    }

    projection::rebuild_thread_projection_conn(conn, &thread_id).map(Some)
}

fn repair_thread_projection_for_run_conn(
    conn: &rusqlite::Connection,
    run_id: &str,
) -> StoreResult<()> {
    let run_id = clean_required(run_id, "run_id")?;
    let projected_thread_id = conn
        .query_row(
            "SELECT thread_id FROM thread_runs WHERE id = ?1",
            [&run_id],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    if let Some(thread_id) = projected_thread_id {
        repair_thread_projection_conn(conn, &thread_id)?;
        return Ok(());
    }

    let ledger_thread_id = conn
        .query_row(
            "SELECT thread_id
             FROM conversation_ledger_events
             WHERE run_id = ?1
             ORDER BY sequence DESC
             LIMIT 1",
            [&run_id],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    if let Some(thread_id) = ledger_thread_id {
        repair_thread_projection_conn(conn, &thread_id)?;
    }
    Ok(())
}

fn repair_thread_projection_for_message_conn(
    conn: &rusqlite::Connection,
    message_id: &str,
) -> StoreResult<()> {
    let message_id = clean_required(message_id, "message_id")?;
    let projected_thread_id = conn
        .query_row(
            "SELECT thread_id FROM thread_messages WHERE id = ?1",
            [&message_id],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    if let Some(thread_id) = projected_thread_id {
        repair_thread_projection_conn(conn, &thread_id)?;
        return Ok(());
    }

    let ledger_thread_id = conn
        .query_row(
            "SELECT thread_id
             FROM conversation_ledger_events
             WHERE json_extract(payload_json, '$.messageId') = ?1
                OR json_extract(payload_json, '$.assistantMessageId') = ?1
             ORDER BY sequence DESC
             LIMIT 1",
            [&message_id],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    if let Some(thread_id) = ledger_thread_id {
        repair_thread_projection_conn(conn, &thread_id)?;
    }
    Ok(())
}

fn repair_missing_thread_projections_conn(conn: &rusqlite::Connection) -> StoreResult<()> {
    // The ledger is authoritative. Recover any missing projection before
    // listing so restart-time history cannot vanish merely because a
    // projection write was interrupted. Existing projections are maintained
    // transactionally on mutation; rebuilding all of them on a read made
    // startup history write-heavy and coupled it to unrelated legacy threads.
    // DISTINCT lets the covering ledger index collapse repeated events
    // before EXCEPT compares the two sets of thread IDs.
    let missing_thread_ids = conn
        .prepare(
            "SELECT DISTINCT thread_id FROM conversation_ledger_events
             EXCEPT SELECT id FROM workroom_threads",
        )?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    for thread_id in missing_thread_ids {
        if let Err(error) = repair_thread_projection_conn(conn, &thread_id) {
            tracing::warn!(
                target: "conversation_store",
                thread_id,
                "could not repair missing thread projection while listing: {error}"
            );
        }
    }
    Ok(())
}

fn select_thread_conn(
    conn: &rusqlite::Connection,
    thread_id: &str,
    limit: Option<i64>,
) -> StoreResult<ThreadSelection> {
    repair_thread_projection_conn(conn, thread_id)?;
    let thread = get_thread_conn(conn, thread_id)?.ok_or_else(|| "thread not found".to_string())?;
    let messages = load_active_branch_projected_conn(conn, thread_id, limit)?;
    Ok(ThreadSelection { thread, messages })
}

pub(crate) fn get_thread_conn(
    conn: &rusqlite::Connection,
    thread_id: &str,
) -> StoreResult<Option<ConversationThread>> {
    repair_thread_projection_conn(conn, thread_id)?;
    conn.query_row(
        "SELECT id, project_id, title, mode, pinned, sort_order, created_at, updated_at,
                archived_at, active_branch_id, active_leaf_message_id, last_run_id
         FROM workroom_threads
         WHERE id = ?1",
        [thread_id],
        row_to_thread,
    )
    .optional()
    .map_err(Into::into)
}

fn list_threads_conn(
    conn: &rusqlite::Connection,
    project_id: Option<&str>,
    mode: Option<&str>,
) -> StoreResult<Vec<ConversationThread>> {
    repair_missing_thread_projections_conn(conn)?;
    list_projected_threads_conn(conn, project_id, mode)
}

fn list_threads_for_projects_conn(
    conn: &rusqlite::Connection,
    project_ids: &[Option<String>],
) -> StoreResult<Vec<ProjectThreadListing>> {
    repair_missing_thread_projections_conn(conn)?;
    Ok(project_ids
        .iter()
        .map(|project_id| {
            let threads = list_projected_threads_conn(conn, project_id.as_deref(), None)
                .inspect_err(|error| {
                    tracing::error!(target: "conversation_store", ?project_id, "could not list conversation threads: {error}");
                })
                .ok();
            ProjectThreadListing {
                project_id: project_id.clone(),
                threads,
            }
        })
        .collect())
}

fn list_projected_threads_conn(
    conn: &rusqlite::Connection,
    project_id: Option<&str>,
    mode: Option<&str>,
) -> StoreResult<Vec<ConversationThread>> {
    let mode = mode.map(str::trim).filter(|value| !value.is_empty());
    let sql_for_project =
        "SELECT id, project_id, title, mode, pinned, sort_order, created_at, updated_at,
                                  archived_at, active_branch_id, active_leaf_message_id, last_run_id
                           FROM workroom_threads
                           WHERE project_id = ?1 AND archived_at IS NULL
                           ORDER BY pinned DESC, sort_order DESC, updated_at DESC";
    let sql_for_project_mode =
        "SELECT id, project_id, title, mode, pinned, sort_order, created_at, updated_at,
                                  archived_at, active_branch_id, active_leaf_message_id, last_run_id
                           FROM workroom_threads
                           WHERE project_id = ?1 AND mode = ?2 AND archived_at IS NULL
                           ORDER BY pinned DESC, sort_order DESC, updated_at DESC";
    let sql_for_scratch =
        "SELECT id, project_id, title, mode, pinned, sort_order, created_at, updated_at,
                                  archived_at, active_branch_id, active_leaf_message_id, last_run_id
                           FROM workroom_threads
                           WHERE project_id IS NULL AND archived_at IS NULL
                           ORDER BY pinned DESC, sort_order DESC, updated_at DESC";
    let sql_for_scratch_mode =
        "SELECT id, project_id, title, mode, pinned, sort_order, created_at, updated_at,
                                  archived_at, active_branch_id, active_leaf_message_id, last_run_id
                           FROM workroom_threads
                           WHERE project_id IS NULL AND mode = ?1 AND archived_at IS NULL
                           ORDER BY pinned DESC, sort_order DESC, updated_at DESC";
    let rows = match (project_id, mode) {
        (Some(project_id), Some(mode)) => conn
            .prepare(sql_for_project_mode)?
            .query_map(rusqlite::params![project_id, mode], row_to_thread)?
            .collect::<Result<Vec<_>, _>>()?,
        (Some(project_id), None) => conn
            .prepare(sql_for_project)?
            .query_map([project_id], row_to_thread)?
            .collect::<Result<Vec<_>, _>>()?,
        (None, Some(mode)) => conn
            .prepare(sql_for_scratch_mode)?
            .query_map([mode], row_to_thread)?
            .collect::<Result<Vec<_>, _>>()?,
        (None, None) => conn
            .prepare(sql_for_scratch)?
            .query_map([], row_to_thread)?
            .collect::<Result<Vec<_>, _>>()?,
    };
    Ok(rows)
}

fn rename_thread_conn(
    conn: &rusqlite::Connection,
    thread_id: &str,
    title: &str,
) -> StoreResult<ConversationThread> {
    let thread_id = clean_required(thread_id, "thread_id")?;
    let title = clean_required(title, "title")?;
    repair_thread_projection_conn(conn, &thread_id)?;
    let now = Utc::now();
    ledger::with_conversation_savepoint(conn, || {
        let thread = get_thread_conn(conn, &thread_id)?
            .ok_or_else(|| format!("thread {thread_id} does not exist"))?;
        ledger::append_event_conn(
            conn,
            NewLedgerEvent {
                id: None,
                thread_id: thread_id.clone(),
                branch_id: thread.active_branch_id.clone(),
                run_id: None,
                parent_event_id: None,
                causal_event_id: None,
                event_type: LedgerEventType::ThreadRenamed,
                actor: LedgerActor::User,
                status: Some("complete".to_string()),
                occurred_at: Some(now),
                payload: json!({
                    "threadId": thread_id,
                    "previousTitle": thread.title,
                    "nextTitle": title,
                    "updatedAt": now,
                }),
            },
        )?;
        repair_thread_projection_conn(conn, &thread_id)?;
        get_thread_conn(conn, &thread_id)?.ok_or_else(|| "thread update failed".into())
    })
}

fn set_thread_pinned_conn(
    conn: &rusqlite::Connection,
    thread_id: &str,
    pinned: bool,
) -> StoreResult<ConversationThread> {
    let thread_id = clean_required(thread_id, "thread_id")?;
    repair_thread_projection_conn(conn, &thread_id)?;
    let now = Utc::now();
    ledger::with_conversation_savepoint(conn, || {
        let thread = get_thread_conn(conn, &thread_id)?
            .ok_or_else(|| format!("thread {thread_id} does not exist"))?;
        ledger::append_event_conn(
            conn,
            NewLedgerEvent {
                id: None,
                thread_id: thread_id.clone(),
                branch_id: thread.active_branch_id.clone(),
                run_id: None,
                parent_event_id: None,
                causal_event_id: None,
                event_type: LedgerEventType::ThreadPinned,
                actor: LedgerActor::User,
                status: Some("complete".to_string()),
                occurred_at: Some(now),
                payload: json!({
                    "threadId": thread_id,
                    "previousPinned": thread.pinned,
                    "nextPinned": pinned,
                    "updatedAt": now,
                }),
            },
        )?;
        repair_thread_projection_conn(conn, &thread_id)?;
        get_thread_conn(conn, &thread_id)?.ok_or_else(|| "thread update failed".into())
    })
}

fn set_thread_sort_order_conn(
    conn: &rusqlite::Connection,
    thread_id: &str,
    sort_order: f64,
) -> StoreResult<ConversationThread> {
    if !sort_order.is_finite() {
        return Err("sort_order must be finite".into());
    }
    let thread_id = clean_required(thread_id, "thread_id")?;
    repair_thread_projection_conn(conn, &thread_id)?;
    let now = Utc::now();
    ledger::with_conversation_savepoint(conn, || {
        let thread = get_thread_conn(conn, &thread_id)?
            .ok_or_else(|| format!("thread {thread_id} does not exist"))?;
        ledger::append_event_conn(
            conn,
            NewLedgerEvent {
                id: None,
                thread_id: thread_id.clone(),
                branch_id: thread.active_branch_id.clone(),
                run_id: None,
                parent_event_id: None,
                causal_event_id: None,
                event_type: LedgerEventType::ThreadSortOrderChanged,
                actor: LedgerActor::User,
                status: Some("complete".to_string()),
                occurred_at: Some(now),
                payload: json!({
                    "threadId": thread_id,
                    "previousSortOrder": thread.sort_order,
                    "nextSortOrder": sort_order,
                    "updatedAt": now,
                }),
            },
        )?;
        repair_thread_projection_conn(conn, &thread_id)?;
        get_thread_conn(conn, &thread_id)?.ok_or_else(|| "thread update failed".into())
    })
}

fn set_thread_mode_conn(
    conn: &rusqlite::Connection,
    input: SetThreadModeInput,
) -> StoreResult<ConversationThread> {
    let thread_id = clean_required(&input.thread_id, "thread_id")?;
    let mode = clean_required(&input.mode, "mode")?;
    repair_thread_projection_conn(conn, &thread_id)?;
    let now = Utc::now();
    ledger::with_conversation_savepoint(conn, || {
        let thread = get_thread_conn(conn, &thread_id)?
            .ok_or_else(|| format!("thread {thread_id} does not exist"))?;
        if thread.archived_at.is_some() {
            return Err(format!("thread {thread_id} is archived").into());
        }
        if thread.mode == mode {
            return Ok(thread);
        }
        ledger::append_event_conn(
            conn,
            NewLedgerEvent {
                id: None,
                thread_id: thread_id.clone(),
                branch_id: thread.active_branch_id.clone(),
                run_id: None,
                parent_event_id: None,
                causal_event_id: None,
                event_type: LedgerEventType::ThreadModeChanged,
                actor: LedgerActor::User,
                status: Some("complete".to_string()),
                occurred_at: Some(now),
                payload: json!({
                    "threadId": thread_id,
                    "previousMode": thread.mode,
                    "nextMode": mode,
                    "updatedAt": now,
                }),
            },
        )?;
        repair_thread_projection_conn(conn, &thread_id)?;
        get_thread_conn(conn, &thread_id)?.ok_or_else(|| "thread mode update failed".into())
    })
}

fn set_active_leaf_message_conn(
    conn: &rusqlite::Connection,
    thread_id: &str,
    message_id: &str,
) -> StoreResult<ConversationThread> {
    let thread_id = clean_required(thread_id, "thread_id")?;
    let message_id = clean_required(message_id, "message_id")?;
    repair_thread_projection_conn(conn, &thread_id)?;
    let thread = get_thread_conn(conn, &thread_id)?
        .ok_or_else(|| format!("thread {thread_id} does not exist"))?;
    if thread.archived_at.is_some() {
        return Err(format!("thread {thread_id} is archived").into());
    }
    let message = get_message_conn(conn, &message_id)?
        .ok_or_else(|| format!("message {message_id} does not exist"))?;
    if message.thread_id != thread.id {
        return Err("active leaf message does not belong to thread".into());
    }

    let now = Utc::now();
    ledger::with_conversation_savepoint(conn, || {
        let branch_id = message
            .branch_id
            .clone()
            .or(thread.active_branch_id.clone())
            .unwrap_or_else(|| ledger::default_branch_id(&thread.id));
        ledger::append_event_conn(
            conn,
            NewLedgerEvent {
                id: None,
                thread_id: thread.id.clone(),
                branch_id: Some(branch_id.clone()),
                run_id: message.run_id.clone(),
                parent_event_id: None,
                causal_event_id: None,
                event_type: LedgerEventType::BranchActiveChanged,
                actor: LedgerActor::User,
                status: Some("complete".to_string()),
                occurred_at: Some(now),
                payload: json!({
                    "threadId": thread.id,
                    "previousBranchId": thread.active_branch_id,
                    "nextBranchId": branch_id,
                    "previousLeafMessageId": thread.active_leaf_message_id,
                    "nextLeafMessageId": message.id,
                    "reason": "select_message",
                    "updatedAt": now,
                }),
            },
        )?;
        repair_thread_projection_conn(conn, &thread_id)?;
        get_thread_conn(conn, &thread_id)?.ok_or_else(|| "thread update failed".into())
    })
}

pub(crate) fn archive_thread_conn(
    conn: &rusqlite::Connection,
    thread_id: &str,
) -> StoreResult<ConversationThread> {
    let thread_id = clean_required(thread_id, "thread_id")?;
    repair_thread_projection_conn(conn, &thread_id)?;
    let now = Utc::now();
    ledger::with_conversation_savepoint(conn, || {
        let thread = get_thread_conn(conn, &thread_id)?
            .ok_or_else(|| format!("thread {thread_id} does not exist"))?;
        ledger::append_event_conn(
            conn,
            NewLedgerEvent {
                id: None,
                thread_id: thread_id.clone(),
                branch_id: thread.active_branch_id.clone(),
                run_id: None,
                parent_event_id: None,
                causal_event_id: None,
                event_type: LedgerEventType::ThreadArchived,
                actor: LedgerActor::User,
                status: Some("archived".to_string()),
                occurred_at: Some(now),
                payload: json!({
                    "threadId": thread_id,
                    "archivedAt": now,
                }),
            },
        )?;
        repair_thread_projection_conn(conn, &thread_id)?;
        get_thread_conn(conn, &thread_id)?.ok_or_else(|| "thread update failed".into())
    })
}

pub(crate) fn delete_thread_conn(
    conn: &rusqlite::Connection,
    thread_id: &str,
    draft_root: Option<&std::path::Path>,
) -> StoreResult<ConversationThread> {
    let thread_id = clean_required(thread_id, "thread_id")?;
    let thread = get_thread_conn(conn, &thread_id)?
        .ok_or_else(|| format!("thread {thread_id} does not exist"))?;
    ledger::with_conversation_savepoint(conn, || {
        let outputs = list_thread_outputs_conn(conn, &thread_id)?;
        let deleted = conn.execute("DELETE FROM workroom_threads WHERE id = ?1", [&thread_id])?;
        if deleted != 1 {
            return Err(format!("thread {thread_id} could not be deleted").into());
        }
        crate::agent::document_drafts::remove_thread_copies(draft_root, &outputs)?;
        Ok(())
    })?;
    Ok(thread)
}

/// One transaction: the new thread and every copied message commit together
/// or not at all. The helpers' own savepoints nest inside this one, and a
/// nested RELEASE commits nothing until the outer one does.
fn fork_thread_conn(
    conn: &rusqlite::Connection,
    input: ForkThreadInput,
) -> StoreResult<ConversationThread> {
    ledger::with_conversation_savepoint(conn, || fork_thread_in_savepoint(conn, input))
}

fn fork_thread_in_savepoint(
    conn: &rusqlite::Connection,
    input: ForkThreadInput,
) -> StoreResult<ConversationThread> {
    repair_thread_projection_conn(conn, &input.thread_id)?;
    let source_thread = get_thread_conn(conn, &input.thread_id)?
        .ok_or_else(|| format!("thread {} does not exist", input.thread_id))?;
    if source_thread.archived_at.is_some() {
        return Err("archived threads cannot be forked".into());
    }
    let title = clean_optional(input.title)
        .unwrap_or_else(|| format!("{} fork", source_thread.title.trim()));
    let forked = if let Some(target_thread_id) = input.target_thread_id {
        let target_thread_id = clean_required(&target_thread_id, "target_thread_id")?;
        if target_thread_id == source_thread.id {
            return Err("target thread must be different from source thread".into());
        }
        repair_thread_projection_conn(conn, &target_thread_id)?;
        if let Some(existing) = get_thread_conn(conn, &target_thread_id)? {
            if existing.archived_at.is_some() {
                return Err("archived threads cannot be fork targets".into());
            }
            if existing.project_id != source_thread.project_id {
                return Err(format!(
                    "target thread {} belongs to project {:?}, not {:?}",
                    existing.id, existing.project_id, source_thread.project_id
                )
                .into());
            }
            if message_count_conn(conn, &existing.id)? > 0 {
                return Err(format!("target thread {} already has messages", existing.id).into());
            }
        }
        ensure_thread_conn(
            conn,
            EnsureThreadInput {
                id: target_thread_id,
                project_id: source_thread.project_id.clone(),
                title: Some(title),
                mode: Some(source_thread.mode.clone()),
            },
        )?
    } else {
        create_thread_conn(
            conn,
            CreateThreadInput {
                project_id: source_thread.project_id.clone(),
                title: Some(title),
                mode: Some(source_thread.mode.clone()),
            },
        )?
    };
    if forked.project_id != source_thread.project_id {
        return Err(format!(
            "target thread {} belongs to project {:?}, not {:?}",
            forked.id, forked.project_id, source_thread.project_id
        )
        .into());
    }
    let target_count = message_count_conn(conn, &forked.id)?;
    if target_count > 0 {
        return Err(format!("target thread {} already has messages", forked.id).into());
    }

    let transcript = load_all_thread_messages_conn(conn, &source_thread.id)?;
    let copy_len = if let Some(from_message_id) = input.from_message_id.as_deref() {
        transcript
            .iter()
            .position(|message| message.id == from_message_id)
            .map(|index| index + 1)
            .ok_or_else(|| {
                format!(
                    "message {from_message_id} does not belong to thread {}",
                    source_thread.id
                )
            })?
    } else if let Some(sequence) = input.from_message_sequence {
        if sequence < 0 {
            return Err("from_message_sequence cannot be negative".into());
        }
        usize::try_from(sequence)
            .map_err(|_| "from_message_sequence is too large")?
            .min(transcript.len())
    } else {
        transcript.len()
    };
    let mut id_map = HashMap::new();
    let base_time = Utc::now();
    for (index, message) in transcript.iter().take(copy_len).enumerate() {
        let new_id = format!("msg_{}", Uuid::new_v4());
        let new_parent = message
            .parent_message_id
            .as_ref()
            .and_then(|parent_id| id_map.get(parent_id).cloned());
        let retry_of_message_id = message
            .retry_of_message_id
            .as_ref()
            .and_then(|retry_id| id_map.get(retry_id).cloned());
        let mut metadata = message.metadata.clone();
        if let Some(object) = metadata.as_object_mut() {
            object.insert(
                "forkedFromMessageId".to_string(),
                Value::String(message.id.clone()),
            );
            object.insert(
                "forkedFromThreadId".to_string(),
                Value::String(source_thread.id.clone()),
            );
        }
        append_message_conn(
            conn,
            AppendMessageInput {
                id: Some(new_id.clone()),
                thread_id: forked.id.clone(),
                project_id: forked.project_id.clone(),
                parent_message_id: new_parent,
                use_active_leaf_parent: false,
                role: message.role.clone(),
                mode: message.mode.clone(),
                content: message.content.clone(),
                content_format: Some(message.content_format.clone()),
                status: Some(message.status.clone()),
                source: message.source.clone(),
                created_at: Some(base_time + chrono::Duration::milliseconds(index as i64)),
                run_id: None,
                retry_of_message_id,
                metadata,
            },
        )?;
        id_map.insert(message.id.clone(), new_id);
    }
    get_thread_conn(conn, &forked.id)?.ok_or_else(|| "forked thread disappeared".into())
}

fn append_message_conn(
    conn: &rusqlite::Connection,
    input: AppendMessageInput,
) -> StoreResult<ThreadMessage> {
    let thread_id = clean_required(&input.thread_id, "thread_id")?;
    repair_thread_projection_conn(conn, &thread_id)?;
    let thread = get_thread_conn(conn, &thread_id)?
        .ok_or_else(|| format!("thread {thread_id} does not exist"))?;
    if thread.project_id != input.project_id {
        return Err(format!(
            "message project {:?} does not match thread project {:?}",
            input.project_id, thread.project_id
        )
        .into());
    }

    let id = input
        .id
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| format!("msg_{}", Uuid::new_v4()));
    let parent_message_id = if input.parent_message_id.is_some() {
        input.parent_message_id
    } else if input.use_active_leaf_parent {
        thread.active_leaf_message_id
    } else {
        None
    };
    let created_at = input.created_at.unwrap_or_else(Utc::now);
    let content_format = input
        .content_format
        .unwrap_or_else(|| "markdown".to_string());
    let status = input.status.unwrap_or_else(|| "complete".to_string());
    let branch_id = if let Some(active_branch_id) = thread.active_branch_id.clone() {
        active_branch_id
    } else {
        ledger::default_branch_id(&thread_id)
    };
    let branch_missing = ledger::get_branch_conn(conn, &branch_id)?.is_none();

    ledger::with_conversation_savepoint(conn, || {
        if branch_missing {
            ledger::append_event_conn(
                conn,
                NewLedgerEvent {
                    id: Some(format!("evt_branch_created_{branch_id}")),
                    thread_id: thread_id.clone(),
                    branch_id: Some(branch_id.clone()),
                    run_id: None,
                    parent_event_id: None,
                    causal_event_id: None,
                    event_type: LedgerEventType::BranchCreated,
                    actor: LedgerActor::System,
                    status: Some("active".to_string()),
                    occurred_at: Some(created_at),
                    payload: json!({
                        "branchId": branch_id,
                        "threadId": thread_id,
                        "parentBranchId": null,
                        "rootMessageId": null,
                        "forkedFromMessageId": null,
                        "activeLeafMessageId": null,
                        "title": "Default",
                        "status": "active",
                        "createdAt": created_at,
                        "updatedAt": created_at,
                        "archivedAt": null,
                        "metadata": {},
                    }),
                },
            )?;
            repair_thread_projection_conn(conn, &thread_id)?;
        }
        ledger::append_event_conn(
            conn,
            NewLedgerEvent {
                id: None,
                thread_id: thread_id.clone(),
                branch_id: Some(branch_id.clone()),
                run_id: input.run_id.clone(),
                parent_event_id: None,
                causal_event_id: None,
                event_type: LedgerEventType::MessageAppended,
                actor: actor_for_role(&input.role),
                status: Some(status.clone()),
                occurred_at: Some(created_at),
                payload: ledger_payloads::message_appended(MessageAppendedPayload {
                    message_id: id.clone(),
                    thread_id: thread_id.clone(),
                    project_id: input.project_id.clone(),
                    parent_message_id: parent_message_id.clone(),
                    branch_id: Some(branch_id.clone()),
                    role: input.role.clone(),
                    mode: input.mode.clone(),
                    content: input.content.clone(),
                    content_format: content_format.clone(),
                    status: status.clone(),
                    source: input.source.clone(),
                    created_at,
                    run_id: input.run_id.clone(),
                    retry_of_message_id: input.retry_of_message_id.clone(),
                    metadata: input.metadata.clone(),
                }),
            },
        )?;
        repair_thread_projection_conn(conn, &thread_id)?;
        get_message_conn(conn, &id)?.ok_or_else(|| "message insert failed".into())
    })
}

#[cfg(test)]
fn record_message_event_conn(
    conn: &rusqlite::Connection,
    input: RecordMessageEventInput,
) -> StoreResult<ThreadMessage> {
    let thread_id = clean_required(&input.thread_id, "thread_id")?;
    let message_id = clean_required(&input.message_id, "message_id")?;
    repair_thread_projection_conn(conn, &thread_id)?;
    let message = get_message_conn(conn, &message_id)?
        .ok_or_else(|| format!("message {message_id} does not exist"))?;
    if message.thread_id != thread_id {
        return Err("message event thread does not match message thread".into());
    }
    let ledger_event_type = message_lifecycle_event_type(&input.event_type)?;
    let now = Utc::now();
    let next_status = input
        .status
        .clone()
        .or_else(|| default_message_lifecycle_status(ledger_event_type.as_str()));

    ledger::with_conversation_savepoint(conn, || {
        ledger::append_event_conn(
            conn,
            NewLedgerEvent {
                id: input.id.clone(),
                thread_id: thread_id.clone(),
                branch_id: message.branch_id.clone(),
                run_id: message.run_id.clone(),
                parent_event_id: None,
                causal_event_id: None,
                event_type: ledger_event_type.clone(),
                actor: actor_for_role(&message.role),
                status: next_status.clone(),
                occurred_at: Some(now),
                payload: json!({
                    "messageId": message.id,
                    "threadId": thread_id,
                    "branchId": message.branch_id,
                    "runId": message.run_id,
                    "partId": input.part_id,
                    "sequence": input.sequence,
                    "eventType": input.event_type,
                    "contentDelta": input.content_delta.clone(),
                    "content": input.content.clone(),
                    "status": next_status.clone(),
                    "errorMessage": input.error_message,
                    "metadata": input.metadata.clone(),
                    "occurredAt": now,
                }),
            },
        )?;

        repair_thread_projection_conn(conn, &thread_id)?;
        get_message_conn(conn, &message_id)?.ok_or_else(|| "message event projection failed".into())
    })
}

/// Flat, cross-branch load of a thread's most recent messages by
/// created_at. Unlike the branch walkers this includes sibling/abandoned
/// branches — kept for tests that assert exactly that divergence. The
/// paginated UI path is branch-aware (`load_message_branch_before_conn`).
#[cfg(test)]
fn load_transcript_conn(
    conn: &rusqlite::Connection,
    thread_id: &str,
    limit: Option<i64>,
) -> StoreResult<Vec<ThreadMessage>> {
    repair_thread_projection_conn(conn, thread_id)?;
    let limit = limit.unwrap_or(200).clamp(1, 500);
    let mut stmt = conn.prepare(
        "SELECT id, thread_id, project_id, branch_id, parent_message_id, role, mode, content,
                content_format, status, source, created_at, run_id, retry_of_message_id,
                metadata_json
         FROM thread_messages
         WHERE thread_id = ?1
         ORDER BY created_at DESC, id DESC
         LIMIT ?2",
    )?;
    let rows = stmt
        .query_map(rusqlite::params![thread_id, limit], row_to_message)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows.into_iter().rev().collect())
}

fn load_active_branch_conn(
    conn: &rusqlite::Connection,
    thread_id: &str,
    limit: Option<i64>,
) -> StoreResult<Vec<ThreadMessage>> {
    repair_thread_projection_conn(conn, thread_id)?;
    load_active_branch_projected_conn(conn, thread_id, limit)
}

fn load_active_branch_projected_conn(
    conn: &rusqlite::Connection,
    thread_id: &str,
    limit: Option<i64>,
) -> StoreResult<Vec<ThreadMessage>> {
    let thread = get_thread_conn(conn, thread_id)?
        .ok_or_else(|| format!("thread {thread_id} does not exist"))?;
    let Some(leaf_message_id) = thread.active_leaf_message_id.as_deref() else {
        return Ok(Vec::new());
    };
    load_message_branch_projected_conn(conn, thread_id, leaf_message_id, limit)
}

fn load_message_branch_conn(
    conn: &rusqlite::Connection,
    thread_id: &str,
    leaf_message_id: &str,
    limit: Option<i64>,
) -> StoreResult<Vec<ThreadMessage>> {
    repair_thread_projection_conn(conn, thread_id)?;
    load_message_branch_projected_conn(conn, thread_id, leaf_message_id, limit)
}

fn load_message_branch_projected_conn(
    conn: &rusqlite::Connection,
    thread_id: &str,
    leaf_message_id: &str,
    limit: Option<i64>,
) -> StoreResult<Vec<ThreadMessage>> {
    let limit = limit.unwrap_or(200).clamp(1, 500) as usize;
    let mut branch = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut next_message_id = Some(clean_required(leaf_message_id, "leaf_message_id")?);

    while let Some(message_id) = next_message_id {
        if branch.len() >= limit {
            break;
        }
        if !seen.insert(message_id.clone()) {
            return Err("message branch contains a cycle".into());
        }
        let message = get_message_conn(conn, &message_id)?
            .ok_or_else(|| format!("message {message_id} does not exist"))?;
        if message.thread_id != thread_id {
            return Err("message branch crossed thread boundary".into());
        }
        next_message_id = message.parent_message_id.clone();
        branch.push(message);
    }

    branch.reverse();
    Ok(branch)
}

/// Continue a branch walk past an earlier page: returns up to `limit`
/// messages strictly above `before_message_id` on the SAME parent chain
/// (oldest→newest). Branch-consistent with `load_active_branch_conn` —
/// the flat created_at cursor is not, because it leaks sibling branches.
/// An empty result means the branch root was already loaded.
fn load_message_branch_before_conn(
    conn: &rusqlite::Connection,
    thread_id: &str,
    before_message_id: &str,
    limit: Option<i64>,
) -> StoreResult<Vec<ThreadMessage>> {
    repair_thread_projection_conn(conn, thread_id)?;
    let before = get_message_conn(conn, before_message_id)?
        .ok_or_else(|| format!("message {before_message_id} does not exist"))?;
    if before.thread_id != thread_id {
        return Err("cursor message belongs to a different thread".into());
    }
    let Some(parent_id) = before.parent_message_id else {
        return Ok(Vec::new());
    };
    load_message_branch_projected_conn(conn, thread_id, &parent_id, limit)
}

fn load_all_thread_messages_conn(
    conn: &rusqlite::Connection,
    thread_id: &str,
) -> StoreResult<Vec<ThreadMessage>> {
    repair_thread_projection_conn(conn, thread_id)?;
    let mut stmt = conn.prepare(
        "SELECT id, thread_id, project_id, branch_id, parent_message_id, role, mode, content,
                content_format, status, source, created_at, run_id, retry_of_message_id,
                metadata_json
         FROM thread_messages
         WHERE thread_id = ?1
         ORDER BY created_at ASC, id ASC",
    )?;
    let rows = stmt
        .query_map([thread_id], row_to_message)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn message_count_conn(conn: &rusqlite::Connection, thread_id: &str) -> StoreResult<i64> {
    repair_thread_projection_conn(conn, thread_id)?;
    conn.query_row(
        "SELECT COUNT(*) FROM thread_messages WHERE thread_id = ?1",
        [thread_id],
        |row| row.get(0),
    )
    .map_err(Into::into)
}

fn get_message_conn(
    conn: &rusqlite::Connection,
    message_id: &str,
) -> StoreResult<Option<ThreadMessage>> {
    repair_thread_projection_for_message_conn(conn, message_id)?;
    conn.query_row(
        "SELECT id, thread_id, project_id, branch_id, parent_message_id, role, mode, content,
                content_format, status, source, created_at, run_id, retry_of_message_id,
                metadata_json
         FROM thread_messages
         WHERE id = ?1",
        [message_id],
        row_to_message,
    )
    .optional()
    .map_err(Into::into)
}

fn compact_thread_conn(
    conn: &rusqlite::Connection,
    input: CompactThreadInput,
) -> StoreResult<ThreadMessage> {
    repair_thread_projection_conn(conn, &input.thread_id)?;
    let thread = get_thread_conn(conn, &input.thread_id)?
        .ok_or_else(|| format!("thread {} does not exist", input.thread_id))?;
    let through_message = get_message_conn(conn, &input.through_message_id)?
        .ok_or_else(|| format!("message {} does not exist", input.through_message_id))?;
    if through_message.thread_id != thread.id {
        return Err("compaction message does not belong to thread".into());
    }
    if thread.active_leaf_message_id.as_deref() != Some(through_message.id.as_str()) {
        return Err("compaction currently requires the active leaf message".into());
    }
    let transcript = load_message_branch_conn(conn, &thread.id, &through_message.id, Some(500))?;
    let through_index = transcript
        .iter()
        .position(|message| message.id == through_message.id)
        .ok_or_else(|| "compaction message not found in transcript".to_string())?;
    let summary = clean_optional(input.summary)
        .unwrap_or_else(|| summarize_messages_for_compaction(&transcript[..=through_index]));
    let compaction_message_id = format!("msg_{}", Uuid::new_v4());
    let now = Utc::now();
    ledger::with_conversation_savepoint(conn, || {
        ledger::append_event_conn(
            conn,
            NewLedgerEvent {
                id: None,
                thread_id: thread.id.clone(),
                branch_id: thread.active_branch_id.clone(),
                run_id: None,
                parent_event_id: None,
                causal_event_id: None,
                event_type: LedgerEventType::CompactionRequested,
                actor: LedgerActor::System,
                status: Some("complete".to_string()),
                occurred_at: Some(now),
                payload: json!({
                    "compactionId": compaction_message_id.clone(),
                    "threadId": thread.id,
                    "branchId": thread.active_branch_id,
                    "throughMessageId": through_message.id,
                    "requestedAt": now,
                    "strategy": "deterministic_summary_v1",
                }),
            },
        )?;
        ledger::append_event_conn(
            conn,
            NewLedgerEvent {
                id: None,
                thread_id: thread.id.clone(),
                branch_id: thread.active_branch_id.clone(),
                run_id: None,
                parent_event_id: None,
                causal_event_id: None,
                event_type: LedgerEventType::CompactionCreated,
                actor: LedgerActor::System,
                status: Some("complete".to_string()),
                occurred_at: Some(now),
                payload: json!({
                    "compactionId": compaction_message_id.clone(),
                    "threadId": thread.id,
                    "branchId": thread.active_branch_id,
                    "throughMessageId": through_message.id,
                    "firstKeptMessageId": compaction_message_id.clone(),
                    "summary": summary.clone(),
                    "tokensBefore": null,
                    "tokensAfter": null,
                    "strategy": "deterministic_summary_v1",
                    "model": null,
                    "promptVersion": "deterministic_summary_v1",
                    "sourceMessageIds": transcript[..=through_index]
                        .iter()
                        .map(|message| message.id.clone())
                        .collect::<Vec<_>>(),
                    "sourceEventIds": [],
                    "sourceHash": null,
                }),
            },
        )?;
        append_message_conn(
            conn,
            AppendMessageInput {
                id: Some(compaction_message_id),
                thread_id: thread.id.clone(),
                project_id: thread.project_id.clone(),
                parent_message_id: Some(through_message.id.clone()),
                use_active_leaf_parent: false,
                role: "system".to_string(),
                mode: thread.mode.clone(),
                content: summary,
                content_format: None,
                status: None,
                source: "compaction".to_string(),
                created_at: Some(now),
                run_id: None,
                retry_of_message_id: None,
                metadata: json!({
                    "throughMessageId": through_message.id,
                    "messageCount": through_index + 1,
                    "strategy": "deterministic_summary_v1",
                }),
            },
        )
    })
}

fn start_run_conn(conn: &rusqlite::Connection, input: StartRunInput) -> StoreResult<ThreadRun> {
    repair_thread_projection_conn(conn, &input.thread_id)?;
    let thread = get_thread_conn(conn, &input.thread_id)?
        .ok_or_else(|| format!("thread {} does not exist", input.thread_id))?;
    if thread.project_id != input.project_id {
        return Err("run project does not match thread project".into());
    }
    let user_message = get_message_conn(conn, &input.user_message_id)?
        .ok_or_else(|| format!("user message {} does not exist", input.user_message_id))?;
    if user_message.thread_id != input.thread_id || user_message.role != "user" {
        return Err("run must start from a user message in the same thread".into());
    }
    // One run in flight per thread, enforced where every surface meets.
    // Two surfaces can now hold the same thread (a Workbench dock that
    // adopted a Workroom conversation), and each start moves the active
    // leaf, so two concurrent runs would interleave on one branch with the
    // second run's context holding the first's question but not its
    // answer. A stale 'running' row from a crash cannot wedge a thread:
    // sweep_interrupted_runs_conn fails those at boot.
    if let Some(in_flight) = running_run_for_thread_conn(conn, &input.thread_id)? {
        return Err(format!(
            "{RUN_IN_FLIGHT_ERROR}: thread {} already has run {} in flight",
            input.thread_id, in_flight.id
        )
        .into());
    }

    let id = input
        .id
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| format!("run_{}", Uuid::new_v4()));
    let started_at = Utc::now();
    let branch_id = if let Some(active_branch_id) = thread.active_branch_id.clone() {
        active_branch_id
    } else {
        ledger::default_branch_id(&thread.id)
    };
    let branch_missing = ledger::get_branch_conn(conn, &branch_id)?.is_none();

    ledger::with_conversation_savepoint(conn, || {
        if branch_missing {
            ledger::append_event_conn(
                conn,
                NewLedgerEvent {
                    id: Some(format!("evt_branch_created_{branch_id}")),
                    thread_id: input.thread_id.clone(),
                    branch_id: Some(branch_id.clone()),
                    run_id: None,
                    parent_event_id: None,
                    causal_event_id: None,
                    event_type: LedgerEventType::BranchCreated,
                    actor: LedgerActor::System,
                    status: Some("active".to_string()),
                    occurred_at: Some(started_at),
                    payload: json!({
                        "branchId": branch_id,
                        "threadId": input.thread_id,
                        "parentBranchId": null,
                        "rootMessageId": null,
                        "forkedFromMessageId": null,
                        "activeLeafMessageId": thread.active_leaf_message_id,
                        "title": "Default",
                        "status": "active",
                        "createdAt": started_at,
                        "updatedAt": started_at,
                        "archivedAt": null,
                        "metadata": {},
                    }),
                },
            )?;
            repair_thread_projection_conn(conn, &input.thread_id)?;
        }
        if let Some(retry_of_run_id) = input.retry_of_run_id.as_deref() {
            ledger::append_event_conn(
                conn,
                NewLedgerEvent {
                    id: None,
                    thread_id: input.thread_id.clone(),
                    branch_id: Some(branch_id.clone()),
                    run_id: Some(retry_of_run_id.to_string()),
                    parent_event_id: None,
                    causal_event_id: None,
                    event_type: LedgerEventType::RetryRequested,
                    actor: LedgerActor::User,
                    status: Some("complete".to_string()),
                    occurred_at: Some(started_at),
                    payload: json!({
                        "requestedRunId": id,
                        "threadId": input.thread_id,
                        "branchId": branch_id.clone(),
                        "userMessageId": input.user_message_id,
                        "retryOfRunId": retry_of_run_id,
                        "requestedAt": started_at,
                    }),
                },
            )?;
            ledger::append_event_conn(
                conn,
                NewLedgerEvent {
                    id: None,
                    thread_id: input.thread_id.clone(),
                    branch_id: Some(branch_id.clone()),
                    run_id: Some(id.clone()),
                    parent_event_id: None,
                    causal_event_id: None,
                    event_type: LedgerEventType::RetryStarted,
                    actor: LedgerActor::User,
                    status: Some("running".to_string()),
                    occurred_at: Some(started_at),
                    payload: json!({
                        "runId": id,
                        "threadId": input.thread_id,
                        "branchId": branch_id.clone(),
                        "userMessageId": input.user_message_id,
                        "retryOfRunId": retry_of_run_id,
                        "startedAt": started_at,
                    }),
                },
            )?;
        }
        ledger::append_event_conn(
            conn,
            NewLedgerEvent {
                id: None,
                thread_id: input.thread_id.clone(),
                branch_id: Some(branch_id.clone()),
                run_id: Some(id.clone()),
                parent_event_id: None,
                causal_event_id: None,
                event_type: LedgerEventType::RunStarted,
                actor: LedgerActor::Agent,
                status: Some("running".to_string()),
                occurred_at: Some(started_at),
                payload: ledger_payloads::run_started(RunStartedPayload {
                    run_id: id.clone(),
                    thread_id: input.thread_id.clone(),
                    project_id: input.project_id.clone(),
                    branch_id: Some(branch_id.clone()),
                    user_message_id: input.user_message_id.clone(),
                    mode: input.mode.clone(),
                    provider: input.provider.clone(),
                    model: input.model.clone(),
                    retry_of_run_id: input.retry_of_run_id.clone(),
                    started_at,
                    metadata: input.metadata.clone(),
                }),
            },
        )?;
        repair_thread_projection_conn(conn, &input.thread_id)?;
        get_run_conn(conn, &id)?.ok_or_else(|| "run insert failed".into())
    })
}

/// The artifact store validates file ownership before asking the ledger to
/// persist the agent's selection. Keep this metadata replayable with the
/// rest of a run.
pub(crate) fn set_run_artifact_outputs_conn(
    conn: &rusqlite::Connection,
    run_id: &str,
    paths: &[std::path::PathBuf],
) -> StoreResult<()> {
    append_run_output_event_conn(
        conn,
        run_id,
        LedgerEventType::RunArtifactOutputsSelected,
        LedgerActor::Agent,
        json!({ "paths": paths }),
    )
}

/// Remove a run's selection so its chips fall back to every file it saved.
/// Only the host clears (a file saved after the selection invalidated it),
/// so the ledger records the System, never the agent, as the actor.
pub(crate) fn clear_run_artifact_outputs_conn(
    conn: &rusqlite::Connection,
    run_id: &str,
) -> StoreResult<()> {
    append_run_output_event_conn(
        conn,
        run_id,
        LedgerEventType::RunArtifactOutputsCleared,
        LedgerActor::System,
        json!({ "reason": "A file saved after the selection invalidated it." }),
    )
}

fn append_run_output_event_conn(
    conn: &rusqlite::Connection,
    run_id: &str,
    event_type: LedgerEventType,
    actor: LedgerActor,
    payload: Value,
) -> StoreResult<()> {
    repair_thread_projection_for_run_conn(conn, run_id)?;
    let run = get_run_conn(conn, run_id)?.ok_or_else(|| format!("run {run_id} does not exist"))?;
    ledger::with_conversation_savepoint(conn, || {
        ledger::append_event_conn(
            conn,
            NewLedgerEvent {
                id: None,
                thread_id: run.thread_id.clone(),
                branch_id: run.branch_id.clone(),
                run_id: Some(run.id.clone()),
                parent_event_id: None,
                causal_event_id: None,
                event_type,
                actor,
                status: Some("complete".into()),
                occurred_at: None,
                payload,
            },
        )?;
        repair_thread_projection_conn(conn, &run.thread_id)?;
        Ok(())
    })
}

fn finish_run_conn(conn: &rusqlite::Connection, input: FinishRunInput) -> StoreResult<ThreadRun> {
    repair_thread_projection_for_run_conn(conn, &input.run_id)?;
    let existing = get_run_conn(conn, &input.run_id)?
        .ok_or_else(|| format!("run {} does not exist", input.run_id))?;
    // Finishing is idempotent: the first terminal status wins so backend
    // and frontend completion paths can both call finish safely.
    if existing.status != "running" {
        return Ok(existing);
    }
    let finished_at = input.finished_at.unwrap_or_else(Utc::now);
    let duration_ms = finished_at
        .signed_duration_since(existing.started_at)
        .num_milliseconds()
        .max(0);
    ledger::with_conversation_savepoint(conn, || {
        if input.error_code.as_deref() == Some(APP_QUIT_ERROR_CODE) {
            interrupt_running_tools_conn(conn, &existing, finished_at)?;
        }

        ledger::append_event_conn(
            conn,
            NewLedgerEvent {
                id: None,
                thread_id: existing.thread_id.clone(),
                branch_id: existing.branch_id.clone(),
                run_id: Some(existing.id.clone()),
                parent_event_id: None,
                causal_event_id: None,
                event_type: match input.status.as_str() {
                    "failed" => LedgerEventType::RunFailed,
                    "cancelled" => LedgerEventType::RunCancelled,
                    _ => LedgerEventType::RunFinished,
                },
                actor: LedgerActor::Agent,
                status: Some(input.status.clone()),
                occurred_at: Some(finished_at),
                payload: json!({
                    "runId": existing.id,
                    "threadId": existing.thread_id,
                    "branchId": existing.branch_id,
                    "status": input.status,
                    "assistantMessageId": input.assistant_message_id,
                    "errorCode": input.error_code,
                    "errorMessage": input.error_message,
                    "startedAt": existing.started_at,
                    "finishedAt": finished_at,
                    "durationMs": duration_ms,
                }),
            },
        )?;
        repair_thread_projection_conn(conn, &existing.thread_id)?;
        get_run_conn(conn, &input.run_id)?.ok_or_else(|| "run update failed".into())
    })
}

/// Close only in-flight receipts on restart. Their effects are unknown;
/// retain inputs and prior successful calls rather than inventing a result.
fn interrupt_running_tools_conn(
    conn: &rusqlite::Connection,
    run: &ThreadRun,
    finished_at: DateTime<Utc>,
) -> StoreResult<()> {
    for call in list_tool_calls_conn(conn, &run.id)?
        .into_iter()
        .filter(|call| call.status == "running")
    {
        if let Some(event) = get_run_event_conn(conn, &call.event_id)? {
            append_run_event_conn(
                conn,
                AppendRunEventInput {
                    id: Some(event.id),
                    run_id: run.id.clone(),
                    thread_id: run.thread_id.clone(),
                    sequence: Some(event.sequence),
                    event_type: event.event_type,
                    summary: format!("Interrupted {} — effects unconfirmed", call.tool_name),
                    detail: json!({"toolName":call.tool_name,"phase":"interrupted","errorCode":APP_QUIT_ERROR_CODE,"effectsConfirmed":false}),
                    group_id: event.group_id,
                    parent_event_id: event.parent_event_id,
                    started_at: Some(event.started_at),
                    finished_at: Some(finished_at),
                    status: Some("interrupted".into()),
                },
            )?;
        }
        record_tool_call_conn(
            conn,
            RecordToolCallInput {
                id: Some(call.id),
                run_id: run.id.clone(),
                event_id: call.event_id,
                tool_name: call.tool_name,
                status: "interrupted".into(),
                input_summary: Some(call.input_summary),
                input_json: Some(call.input_json),
                output_summary: Some(
                    "The app quit before a receipt was recorded; effects are unconfirmed.".into(),
                ),
                output_json: Some(
                    json!({"errorCode":APP_QUIT_ERROR_CODE,"effectsConfirmed":false}),
                ),
                started_at: Some(call.started_at),
                finished_at: Some(finished_at),
            },
        )?;
    }
    Ok(())
}

/// Error code recorded when the app quit while a run was still in flight.
/// The frontend rehydrates these runs as neutral "interrupted" turns rather
/// than red failures, mirroring the `user_stop` presentation.
pub const APP_QUIT_ERROR_CODE: &str = "app_quit";

/// Startup sweep: a run still `running` when the app boots was interrupted —
/// the process quit before any finish path could record a terminal status.
/// Mark it failed with `errorCode 'app_quit'`, finishing at the run's last
/// durable ledger event so the recorded duration covers the work that
/// actually happened. Runs before any transcript load; idempotent because
/// `finish_run_conn` keeps the first terminal status, and cheap because a
/// clean shutdown leaves no `running` rows.
pub(crate) fn sweep_interrupted_runs_conn(
    conn: &rusqlite::Connection,
) -> StoreResult<Vec<ThreadRun>> {
    let run_ids = {
        let mut stmt = conn.prepare(
            "SELECT id FROM thread_runs WHERE status = 'running' ORDER BY started_at ASC, id ASC",
        )?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        rows
    };
    let mut interrupted = Vec::with_capacity(run_ids.len());
    for run_id in run_ids {
        // Per-run fault tolerance: one thread whose projection cannot
        // rebuild for any reason must not block the repair of every other
        // interrupted run. finish_run_conn rolls back its own savepoint.
        let result = last_run_ledger_activity_conn(conn, &run_id).and_then(|finished_at| {
            finish_run_conn(
                conn,
                FinishRunInput {
                    run_id: run_id.clone(),
                    status: "failed".to_string(),
                    assistant_message_id: None,
                    error_code: Some(APP_QUIT_ERROR_CODE.to_string()),
                    error_message: Some("The app quit before the run finished.".to_string()),
                    finished_at,
                },
            )
        });
        match result {
            Ok(run) => interrupted.push(run),
            Err(error) => tracing::warn!(
                target: "conversation_store",
                run_id,
                "could not mark interrupted run: {error}"
            ),
        }
    }
    Ok(interrupted)
}

/// When the run's last durable ledger event happened. `sequence` is
/// monotonic per thread, so the highest sequence for a run is its latest
/// event; `run.started` itself is an event, so an existing run always has
/// at least one.
fn last_run_ledger_activity_conn(
    conn: &rusqlite::Connection,
    run_id: &str,
) -> StoreResult<Option<DateTime<Utc>>> {
    let occurred_at: Option<String> = conn
        .query_row(
            "SELECT occurred_at
             FROM conversation_ledger_events
             WHERE run_id = ?1
             ORDER BY sequence DESC
             LIMIT 1",
            [run_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(occurred_at
        .as_deref()
        .and_then(|value| DateTime::parse_from_rfc3339(value).ok())
        .map(|value| value.with_timezone(&Utc)))
}

fn get_run_conn(conn: &rusqlite::Connection, run_id: &str) -> StoreResult<Option<ThreadRun>> {
    repair_thread_projection_for_run_conn(conn, run_id)?;
    conn.query_row(
        "SELECT id, thread_id, project_id, branch_id, user_message_id, assistant_message_id, mode,
                provider, model, status, started_at, finished_at, duration_ms, error_code,
                error_message, retry_of_run_id, context_snapshot_id, metadata_json
         FROM thread_runs
         WHERE id = ?1",
        [run_id],
        row_to_run,
    )
    .optional()
    .map_err(Into::into)
}

fn list_thread_runs_conn(
    conn: &rusqlite::Connection,
    thread_id: &str,
) -> StoreResult<Vec<ThreadRun>> {
    repair_thread_projection_conn(conn, thread_id)?;
    let mut stmt = conn.prepare(
        "SELECT id, thread_id, project_id, branch_id, user_message_id, assistant_message_id, mode,
                provider, model, status, started_at, finished_at, duration_ms, error_code,
                error_message, retry_of_run_id, context_snapshot_id, metadata_json
         FROM thread_runs
         WHERE thread_id = ?1
         ORDER BY started_at DESC, id DESC",
    )?;
    let rows = stmt
        .query_map([thread_id], row_to_run)?
        .collect::<Result<Vec<_>, rusqlite::Error>>()?;
    Ok(rows)
}

/// Stable prefix of the error `start_run` returns when the thread already
/// has a live run. The frontend matches on it to say "already running"
/// instead of "failed to start".
pub const RUN_IN_FLIGHT_ERROR: &str = "run_in_flight";

fn running_run_for_thread_conn(
    conn: &rusqlite::Connection,
    thread_id: &str,
) -> StoreResult<Option<ThreadRun>> {
    conn.query_row(
        "SELECT id, thread_id, project_id, branch_id, user_message_id, assistant_message_id, mode,
                provider, model, status, started_at, finished_at, duration_ms, error_code,
                error_message, retry_of_run_id, context_snapshot_id, metadata_json
         FROM thread_runs
         WHERE thread_id = ?1 AND status = 'running'
         ORDER BY started_at DESC, id DESC
         LIMIT 1",
        [thread_id],
        row_to_run,
    )
    .optional()
    .map_err(Into::into)
}

pub(crate) fn append_run_event_conn(
    conn: &rusqlite::Connection,
    input: AppendRunEventInput,
) -> StoreResult<RunEvent> {
    repair_thread_projection_conn(conn, &input.thread_id)?;
    let run = get_run_conn(conn, &input.run_id)?
        .ok_or_else(|| format!("run {} does not exist", input.run_id))?;
    if run.thread_id != input.thread_id {
        return Err("run event thread does not match run thread".into());
    }
    let id = input
        .id
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| format!("event_{}", Uuid::new_v4()));
    let sequence = match input.sequence {
        Some(sequence) => sequence,
        None => conn.query_row(
            "SELECT COALESCE(MAX(sequence), 0) + 1 FROM run_events WHERE run_id = ?1",
            [&input.run_id],
            |row| row.get(0),
        )?,
    };
    let started_at = input.started_at.unwrap_or_else(Utc::now);
    let status = input.status.unwrap_or_else(|| "complete".to_string());
    let branch_id = run.branch_id.clone();
    ledger::with_conversation_savepoint(conn, || {
        ledger::append_event_conn(
            conn,
            NewLedgerEvent {
                id: None,
                thread_id: input.thread_id.clone(),
                branch_id: branch_id.clone(),
                run_id: Some(input.run_id.clone()),
                parent_event_id: None,
                causal_event_id: None,
                event_type: ledger::run_activity_ledger_type(&input.event_type),
                actor: LedgerActor::Agent,
                status: Some(status.clone()),
                occurred_at: Some(started_at),
                payload: ledger_payloads::run_activity(RunActivityPayload {
                    event_id: id.clone(),
                    run_id: input.run_id.clone(),
                    thread_id: input.thread_id.clone(),
                    branch_id: branch_id.clone(),
                    sequence,
                    event_type: input.event_type.clone(),
                    summary: input.summary.clone(),
                    detail: input.detail.clone(),
                    group_id: input.group_id.clone(),
                    parent_event_id: input.parent_event_id.clone(),
                    started_at,
                    finished_at: input.finished_at,
                    status: status.clone(),
                }),
            },
        )?;
        repair_thread_projection_conn(conn, &input.thread_id)?;
        get_run_event_conn(conn, &id)?.ok_or_else(|| "event insert failed".into())
    })
}

fn get_run_event_conn(
    conn: &rusqlite::Connection,
    event_id: &str,
) -> StoreResult<Option<RunEvent>> {
    conn.query_row(
        "SELECT id, run_id, thread_id, branch_id, sequence, event_type, summary, detail_json,
                group_id, parent_event_id, started_at, finished_at, status
         FROM run_events
         WHERE id = ?1",
        [event_id],
        row_to_run_event,
    )
    .optional()
    .map_err(Into::into)
}

fn load_run_events_conn(conn: &rusqlite::Connection, run_id: &str) -> StoreResult<Vec<RunEvent>> {
    repair_thread_projection_for_run_conn(conn, run_id)?;
    let mut stmt = conn.prepare(
        "SELECT id, run_id, thread_id, branch_id, sequence, event_type, summary, detail_json,
                group_id, parent_event_id, started_at, finished_at, status
         FROM run_events
         WHERE run_id = ?1
         ORDER BY sequence ASC",
    )?;
    let rows = stmt
        .query_map([run_id], row_to_run_event)?
        .collect::<Result<Vec<_>, rusqlite::Error>>()?;
    Ok(rows)
}

fn record_context_snapshot_conn(
    conn: &rusqlite::Connection,
    input: RecordContextSnapshotInput,
) -> StoreResult<ContextSnapshot> {
    repair_thread_projection_conn(conn, &input.thread_id)?;
    let run = get_run_conn(conn, &input.run_id)?
        .ok_or_else(|| format!("run {} does not exist", input.run_id))?;
    if run.thread_id != input.thread_id {
        return Err("context snapshot thread does not match run thread".into());
    }
    let id = input
        .id
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| format!("ctx_{}", Uuid::new_v4()));
    let created_at = Utc::now();
    let branch_id = run.branch_id.clone();
    ledger::with_conversation_savepoint(conn, || {
        ledger::append_event_conn(
            conn,
            NewLedgerEvent {
                id: None,
                thread_id: input.thread_id.clone(),
                branch_id: branch_id.clone(),
                run_id: Some(input.run_id.clone()),
                parent_event_id: None,
                causal_event_id: None,
                event_type: LedgerEventType::RunContextBuilt,
                actor: LedgerActor::System,
                status: Some("complete".to_string()),
                occurred_at: Some(created_at),
                payload: json!({
                    "snapshotId": id,
                    "threadId": input.thread_id,
                    "branchId": branch_id,
                    "runId": input.run_id,
                    "strategy": input.strategy,
                    "tokenBudget": input.token_budget,
                    "messageCount": input.messages.as_array().map(|messages| messages.len()),
                    "sourceCount": input.sources.as_array().map(|sources| sources.len()),
                    "omittedCount": input.omitted.as_array().map(|omitted| omitted.len()),
                    "builtAt": created_at,
                }),
            },
        )?;
        ledger::append_event_conn(
            conn,
            NewLedgerEvent {
                id: None,
                thread_id: input.thread_id.clone(),
                branch_id: branch_id.clone(),
                run_id: Some(input.run_id.clone()),
                parent_event_id: None,
                causal_event_id: None,
                event_type: LedgerEventType::ContextSnapshotRecorded,
                actor: LedgerActor::System,
                status: Some("complete".to_string()),
                occurred_at: Some(created_at),
                payload: json!({
                    "snapshotId": id,
                    "threadId": input.thread_id,
                    "branchId": branch_id,
                    "runId": input.run_id,
                    "createdAt": created_at,
                    "strategy": input.strategy,
                    "tokenBudget": input.token_budget,
                    "messages": input.messages,
                    "sources": input.sources,
                    "omitted": input.omitted,
                    "summary": input.summary,
                }),
            },
        )?;
        repair_thread_projection_conn(conn, &input.thread_id)?;
        get_context_snapshot_conn(conn, &id)?.ok_or_else(|| "context snapshot insert failed".into())
    })
}

fn get_context_snapshot_conn(
    conn: &rusqlite::Connection,
    snapshot_id: &str,
) -> StoreResult<Option<ContextSnapshot>> {
    conn.query_row(
        "SELECT id, thread_id, branch_id, run_id, created_at, strategy, token_budget,
                messages_json, sources_json, omitted_json, summary
         FROM thread_context_snapshots
         WHERE id = ?1",
        [snapshot_id],
        row_to_context_snapshot,
    )
    .optional()
    .map_err(Into::into)
}

pub(crate) fn create_thread_output_conn(
    conn: &rusqlite::Connection,
    input: CreateThreadOutputInput,
) -> StoreResult<ThreadOutput> {
    create_thread_output_as_conn(conn, input, LedgerActor::Agent)
}

/// Attribution belongs to the trusted caller, never model-provided JSON.
pub(crate) fn create_thread_output_as_conn(
    conn: &rusqlite::Connection,
    input: CreateThreadOutputInput,
    actor: LedgerActor,
) -> StoreResult<ThreadOutput> {
    repair_thread_projection_conn(conn, &input.thread_id)?;
    let thread = get_thread_conn(conn, &input.thread_id)?
        .ok_or_else(|| format!("thread {} does not exist", input.thread_id))?;
    let mut branch_id = thread.active_branch_id.clone();
    if let Some(run_id) = input.run_id.as_deref() {
        let run =
            get_run_conn(conn, run_id)?.ok_or_else(|| format!("run {run_id} does not exist"))?;
        if run.thread_id != thread.id {
            return Err("thread output run does not match output thread".into());
        }
        branch_id = run.branch_id;
    }
    let id = input
        .id
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| format!("out_{}", Uuid::new_v4()));
    let now = Utc::now();
    let kind = clean_required(&input.kind, "kind")?;
    let title = clean_required(&input.title, "title")?;
    let status = input.status.unwrap_or_else(|| "ready".to_string());
    let existing_output = get_thread_output_conn(conn, &id)?;
    ledger::with_conversation_savepoint(conn, || {
        ledger::append_event_conn(
            conn,
            NewLedgerEvent {
                id: None,
                thread_id: thread.id.clone(),
                branch_id: branch_id.clone(),
                run_id: input.run_id.clone(),
                parent_event_id: None,
                causal_event_id: None,
                event_type: if status == "ready" || status == "complete" {
                    LedgerEventType::OutputFinalized
                } else if existing_output.is_some() {
                    LedgerEventType::OutputDelta
                } else {
                    LedgerEventType::OutputCreated
                },
                actor,
                status: Some(status.clone()),
                occurred_at: Some(now),
                payload: ledger_payloads::thread_output(ThreadOutputPayload {
                    output_id: id.clone(),
                    thread_id: thread.id.clone(),
                    branch_id: branch_id.clone(),
                    run_id: input.run_id.clone(),
                    kind: kind.clone(),
                    title: title.clone(),
                    status: status.clone(),
                    path: input.path.clone(),
                    content: input.content.clone(),
                    created_at: now,
                    updated_at: now,
                }),
            },
        )?;
        repair_thread_projection_conn(conn, &thread.id)?;
        get_thread_output_conn(conn, &id)?.ok_or_else(|| "thread output insert failed".into())
    })
}

pub(crate) fn get_thread_output_conn(
    conn: &rusqlite::Connection,
    output_id: &str,
) -> StoreResult<Option<ThreadOutput>> {
    conn.query_row(
        "SELECT id, thread_id, branch_id, run_id, kind, title, status, path, content_json, created_at, updated_at
         FROM thread_outputs
         WHERE id = ?1",
        [output_id],
        row_to_thread_output,
    )
    .optional()
    .map_err(Into::into)
}

fn list_thread_outputs_conn(
    conn: &rusqlite::Connection,
    thread_id: &str,
) -> StoreResult<Vec<ThreadOutput>> {
    repair_thread_projection_conn(conn, thread_id)?;
    let mut stmt = conn.prepare(
        "SELECT id, thread_id, branch_id, run_id, kind, title, status, path, content_json, created_at, updated_at
         FROM thread_outputs
         WHERE thread_id = ?1
         ORDER BY updated_at DESC, id DESC",
    )?;
    let rows = stmt
        .query_map([thread_id], row_to_thread_output)?
        .collect::<Result<Vec<_>, rusqlite::Error>>()?;
    Ok(rows)
}

pub(crate) fn record_tool_call_conn(
    conn: &rusqlite::Connection,
    input: RecordToolCallInput,
) -> StoreResult<ToolCallRecord> {
    repair_thread_projection_for_run_conn(conn, &input.run_id)?;
    let run = get_run_conn(conn, &input.run_id)?
        .ok_or_else(|| format!("run {} does not exist", input.run_id))?;
    let event = get_run_event_conn(conn, &input.event_id)?
        .ok_or_else(|| format!("run event {} does not exist", input.event_id))?;
    if event.run_id != run.id {
        return Err("tool call event does not belong to run".into());
    }
    let id = input
        .id
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| format!("tool_{}", Uuid::new_v4()));
    let started_at = input.started_at.unwrap_or(event.started_at);
    let finished_at = input.finished_at.or(event.finished_at);
    let output_value = input.output_json.clone();
    let tool_name = clean_required(&input.tool_name, "tool_name")?;
    let status = clean_required(&input.status, "status")?;
    let tool_phase = event
        .detail
        .get("phase")
        .and_then(Value::as_str)
        .unwrap_or_default();
    ledger::with_conversation_savepoint(conn, || {
        ledger::append_event_conn(
            conn,
            NewLedgerEvent {
                id: None,
                thread_id: run.thread_id.clone(),
                branch_id: event.branch_id.clone().or(run.branch_id.clone()),
                run_id: Some(run.id.clone()),
                parent_event_id: None,
                causal_event_id: None,
                event_type: match status.as_str() {
                    "running" if tool_phase == "prepared" => LedgerEventType::ToolCallPrepared,
                    "running" => LedgerEventType::ToolCallStarted,
                    "failed" | "complete" => LedgerEventType::ToolCallFinished,
                    _ => LedgerEventType::ToolCallPartial,
                },
                actor: LedgerActor::Tool,
                status: Some(status.clone()),
                occurred_at: Some(started_at),
                payload: json!({
                    "toolCallId": id,
                    "runId": run.id,
                    "threadId": run.thread_id,
                    "branchId": event.branch_id,
                    "eventId": event.id,
                    "toolName": tool_name,
                    "status": status,
                    "inputSummary": input.input_summary,
                    "input": input.input_json,
                    "outputSummary": input.output_summary,
                    "output": output_value,
                    "startedAt": started_at,
                    "finishedAt": finished_at,
                }),
            },
        )?;
        repair_thread_projection_conn(conn, &run.thread_id)?;
        get_tool_call_conn(conn, &id)?.ok_or_else(|| "tool call insert failed".into())
    })
}

fn get_tool_call_conn(
    conn: &rusqlite::Connection,
    tool_call_id: &str,
) -> StoreResult<Option<ToolCallRecord>> {
    conn.query_row(
        "SELECT id, run_id, event_id, tool_name, status, input_summary, input_json,
                output_summary, output_json, started_at, finished_at
         FROM tool_calls
         WHERE id = ?1",
        [tool_call_id],
        row_to_tool_call,
    )
    .optional()
    .map_err(Into::into)
}

fn list_tool_calls_conn(
    conn: &rusqlite::Connection,
    run_id: &str,
) -> StoreResult<Vec<ToolCallRecord>> {
    repair_thread_projection_for_run_conn(conn, run_id)?;
    let mut stmt = conn.prepare(
        "SELECT id, run_id, event_id, tool_name, status, input_summary, input_json,
                output_summary, output_json, started_at, finished_at
         FROM tool_calls
         WHERE run_id = ?1
         ORDER BY started_at ASC, id ASC",
    )?;
    let rows = stmt
        .query_map([run_id], row_to_tool_call)?
        .collect::<Result<Vec<_>, rusqlite::Error>>()?;
    Ok(rows)
}

#[cfg(test)]
fn record_branch_summary_conn(
    conn: &rusqlite::Connection,
    input: RecordBranchSummaryInput,
) -> StoreResult<()> {
    let thread_id = clean_required(&input.thread_id, "thread_id")?;
    let branch_id = clean_required(&input.branch_id, "branch_id")?;
    let summary = clean_required(&input.summary, "summary")?;
    repair_thread_projection_conn(conn, &thread_id)?;
    let branch = ledger::get_branch_conn(conn, &branch_id)?
        .ok_or_else(|| format!("branch {branch_id} does not exist"))?;
    if branch.thread_id != thread_id {
        return Err("branch summary thread does not match branch thread".into());
    }
    let now = Utc::now();
    let title = clean_optional(input.title);

    ledger::with_conversation_savepoint(conn, || {
        ledger::append_event_conn(
            conn,
            NewLedgerEvent {
                id: input.id,
                thread_id: thread_id.clone(),
                branch_id: Some(branch_id.clone()),
                run_id: None,
                parent_event_id: None,
                causal_event_id: None,
                event_type: LedgerEventType::BranchSummaryCreated,
                actor: LedgerActor::Agent,
                status: Some("complete".to_string()),
                occurred_at: Some(now),
                payload: json!({
                    "threadId": thread_id,
                    "branchId": branch_id.clone(),
                    "summary": summary,
                    "title": title.clone(),
                    "metadata": input.metadata.clone(),
                    "createdAt": now,
                }),
            },
        )?;
        repair_thread_projection_conn(conn, &thread_id)?;
        Ok(())
    })
}

fn add_source_ref_conn(
    conn: &rusqlite::Connection,
    input: AddSourceRefInput,
) -> StoreResult<SourceRef> {
    let id = input
        .id
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| format!("src_{}", Uuid::new_v4()));
    let thread_id = input
        .thread_id
        .as_deref()
        .ok_or_else(|| "conversation source refs require thread_id".to_string())?;
    repair_thread_projection_conn(conn, thread_id)?;
    ledger::with_conversation_savepoint(conn, || {
        let thread = get_thread_conn(conn, thread_id)?
            .ok_or_else(|| format!("thread {thread_id} does not exist"))?;
        let branch_id = thread.active_branch_id.clone();
        ledger::append_event_conn(
            conn,
            NewLedgerEvent {
                id: None,
                thread_id: thread_id.to_string(),
                branch_id: branch_id.clone(),
                run_id: None,
                parent_event_id: None,
                causal_event_id: None,
                event_type: LedgerEventType::SourceRefAdded,
                actor: LedgerActor::System,
                status: Some("complete".to_string()),
                occurred_at: Some(Utc::now()),
                payload: json!({
                    "sourceRefId": id,
                    "projectId": input.project_id,
                    "threadId": input.thread_id,
                    "branchId": branch_id,
                    "sourceType": input.source_type,
                    "title": input.title,
                    "uri": input.uri,
                    "trustedState": input.trusted_state,
                    "metadata": input.metadata,
                }),
            },
        )?;
        repair_thread_projection_conn(conn, thread_id)?;
        get_source_ref_conn(conn, &id)?.ok_or_else(|| "source ref insert failed".into())
    })
}

fn list_source_refs_conn(
    conn: &rusqlite::Connection,
    project_id: Option<&str>,
    thread_id: Option<&str>,
) -> StoreResult<Vec<SourceRef>> {
    if let Some(thread_id) = thread_id {
        repair_thread_projection_conn(conn, thread_id)?;
    }
    let mut stmt = conn.prepare(
        "SELECT id, project_id, thread_id, source_type, title, uri, trusted_state, metadata_json
         FROM source_refs
         WHERE (?1 IS NULL OR project_id = ?1)
           AND (?2 IS NULL OR thread_id = ?2)
         ORDER BY title, id",
    )?;
    let rows = stmt
        .query_map(rusqlite::params![project_id, thread_id], row_to_source_ref)?
        .collect::<Result<Vec<_>, rusqlite::Error>>()?;
    Ok(rows)
}

fn get_source_ref_conn(
    conn: &rusqlite::Connection,
    source_ref_id: &str,
) -> StoreResult<Option<SourceRef>> {
    conn.query_row(
        "SELECT id, project_id, thread_id, source_type, title, uri, trusted_state, metadata_json
         FROM source_refs
         WHERE id = ?1",
        [source_ref_id],
        row_to_source_ref,
    )
    .optional()
    .map_err(Into::into)
}

fn add_citation_conn(
    conn: &rusqlite::Connection,
    input: AddCitationInput,
) -> StoreResult<Citation> {
    repair_thread_projection_for_run_conn(conn, &input.run_id)?;
    let id = input
        .id
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| format!("cite_{}", Uuid::new_v4()));
    let display_number: i64 = conn.query_row(
        "SELECT COALESCE(MAX(display_number), 0) + 1 FROM citations WHERE run_id = ?1",
        [&input.run_id],
        |row| row.get(0),
    )?;
    let run = get_run_conn(conn, &input.run_id)?
        .ok_or_else(|| format!("run {} does not exist", input.run_id))?;
    let branch_id = run.branch_id.clone();
    ledger::with_conversation_savepoint(conn, || {
        ledger::append_event_conn(
            conn,
            NewLedgerEvent {
                id: None,
                thread_id: run.thread_id.clone(),
                branch_id: branch_id.clone(),
                run_id: Some(input.run_id.clone()),
                parent_event_id: None,
                causal_event_id: None,
                event_type: LedgerEventType::CitationAdded,
                actor: LedgerActor::System,
                status: Some("complete".to_string()),
                occurred_at: Some(Utc::now()),
                payload: json!({
                    "citationId": id,
                    "threadId": run.thread_id,
                    "branchId": branch_id,
                    "runId": input.run_id,
                    "assistantMessageId": input.assistant_message_id,
                    "sourceRefId": input.source_ref_id,
                    "displayNumber": display_number,
                    "quote": input.quote,
                    "locationLabel": input.location_label,
                    "sourceOffsetStart": input.source_offset_start,
                    "sourceOffsetEnd": input.source_offset_end,
                    "metadata": input.metadata,
                }),
            },
        )?;
        repair_thread_projection_conn(conn, &run.thread_id)?;
        get_citation_conn(conn, &id)?.ok_or_else(|| "citation insert failed".into())
    })
}

fn get_citation_conn(
    conn: &rusqlite::Connection,
    citation_id: &str,
) -> StoreResult<Option<Citation>> {
    conn.query_row(
        "SELECT id, run_id, branch_id, assistant_message_id, source_ref_id, display_number, quote,
                location_label, source_offset_start, source_offset_end, metadata_json
         FROM citations
         WHERE id = ?1",
        [citation_id],
        row_to_citation,
    )
    .optional()
    .map_err(Into::into)
}

fn find_citation_for_inspection_conn(
    conn: &rusqlite::Connection,
    citation_id: &str,
) -> StoreResult<Option<Citation>> {
    if let Some(citation) = get_citation_conn(conn, citation_id)? {
        return Ok(Some(citation));
    }
    conn.query_row(
        "SELECT c.id, c.run_id, c.branch_id, c.assistant_message_id, c.source_ref_id,
                c.display_number, c.quote, c.location_label, c.source_offset_start, c.source_offset_end,
                c.metadata_json
         FROM citations c
         JOIN thread_runs r ON r.id = c.run_id
         WHERE json_extract(c.metadata_json, '$.originalCitationId') = ?1
         ORDER BY r.started_at DESC, c.display_number ASC
         LIMIT 1",
        [citation_id],
        row_to_citation,
    )
    .optional()
    .map_err(Into::into)
}

fn list_citations_for_message_conn(
    conn: &rusqlite::Connection,
    message_id: &str,
) -> StoreResult<Vec<Citation>> {
    repair_thread_projection_for_message_conn(conn, message_id)?;
    let mut stmt = conn.prepare(
        "SELECT id, run_id, branch_id, assistant_message_id, source_ref_id, display_number, quote,
                location_label, source_offset_start, source_offset_end, metadata_json
         FROM citations
         WHERE assistant_message_id = ?1
         ORDER BY display_number, id",
    )?;
    let rows = stmt
        .query_map([message_id], row_to_citation)?
        .collect::<Result<Vec<_>, rusqlite::Error>>()?;
    Ok(rows)
}

fn row_to_thread(row: &Row<'_>) -> rusqlite::Result<ConversationThread> {
    Ok(ConversationThread {
        id: row.get(0)?,
        project_id: row.get(1)?,
        title: row.get(2)?,
        mode: row.get(3)?,
        pinned: row.get::<_, i64>(4)? != 0,
        sort_order: row.get(5)?,
        created_at: parse_datetime_column(row, 6)?,
        updated_at: parse_datetime_column(row, 7)?,
        archived_at: parse_optional_datetime_column(row, 8)?,
        active_branch_id: row.get(9)?,
        active_leaf_message_id: row.get(10)?,
        last_run_id: row.get(11)?,
    })
}

fn row_to_message(row: &Row<'_>) -> rusqlite::Result<ThreadMessage> {
    Ok(ThreadMessage {
        id: row.get(0)?,
        thread_id: row.get(1)?,
        project_id: row.get(2)?,
        branch_id: row.get(3)?,
        parent_message_id: row.get(4)?,
        role: row.get(5)?,
        mode: row.get(6)?,
        content: row.get(7)?,
        content_format: row.get(8)?,
        status: row.get(9)?,
        source: row.get(10)?,
        created_at: parse_datetime_column(row, 11)?,
        run_id: row.get(12)?,
        retry_of_message_id: row.get(13)?,
        metadata: parse_json_column(row, 14)?,
    })
}

fn row_to_run(row: &Row<'_>) -> rusqlite::Result<ThreadRun> {
    Ok(ThreadRun {
        id: row.get(0)?,
        thread_id: row.get(1)?,
        project_id: row.get(2)?,
        branch_id: row.get(3)?,
        user_message_id: row.get(4)?,
        assistant_message_id: row.get(5)?,
        mode: row.get(6)?,
        provider: row.get(7)?,
        model: row.get(8)?,
        status: row.get(9)?,
        started_at: parse_datetime_column(row, 10)?,
        finished_at: parse_optional_datetime_column(row, 11)?,
        duration_ms: row.get(12)?,
        error_code: row.get(13)?,
        error_message: row.get(14)?,
        retry_of_run_id: row.get(15)?,
        context_snapshot_id: row.get(16)?,
        metadata: parse_json_column(row, 17)?,
    })
}

fn row_to_run_event(row: &Row<'_>) -> rusqlite::Result<RunEvent> {
    Ok(RunEvent {
        id: row.get(0)?,
        run_id: row.get(1)?,
        thread_id: row.get(2)?,
        branch_id: row.get(3)?,
        sequence: row.get(4)?,
        event_type: row.get(5)?,
        summary: row.get(6)?,
        detail: parse_json_column(row, 7)?,
        group_id: row.get(8)?,
        parent_event_id: row.get(9)?,
        started_at: parse_datetime_column(row, 10)?,
        finished_at: parse_optional_datetime_column(row, 11)?,
        status: row.get(12)?,
    })
}

fn row_to_context_snapshot(row: &Row<'_>) -> rusqlite::Result<ContextSnapshot> {
    Ok(ContextSnapshot {
        id: row.get(0)?,
        thread_id: row.get(1)?,
        branch_id: row.get(2)?,
        run_id: row.get(3)?,
        created_at: parse_datetime_column(row, 4)?,
        strategy: row.get(5)?,
        token_budget: row.get(6)?,
        messages: parse_json_column(row, 7)?,
        sources: parse_json_column(row, 8)?,
        omitted: parse_json_column(row, 9)?,
        summary: row.get(10)?,
    })
}

fn row_to_thread_output(row: &Row<'_>) -> rusqlite::Result<ThreadOutput> {
    Ok(ThreadOutput {
        id: row.get(0)?,
        thread_id: row.get(1)?,
        branch_id: row.get(2)?,
        run_id: row.get(3)?,
        kind: row.get(4)?,
        title: row.get(5)?,
        status: row.get(6)?,
        path: row.get(7)?,
        content: parse_json_column(row, 8)?,
        created_at: parse_datetime_column(row, 9)?,
        updated_at: parse_datetime_column(row, 10)?,
    })
}

fn row_to_tool_call(row: &Row<'_>) -> rusqlite::Result<ToolCallRecord> {
    let output_json: Option<String> = row.get(8)?;
    Ok(ToolCallRecord {
        id: row.get(0)?,
        run_id: row.get(1)?,
        event_id: row.get(2)?,
        tool_name: row.get(3)?,
        status: row.get(4)?,
        input_summary: row.get(5)?,
        input_json: parse_json_column(row, 6)?,
        output_summary: row.get(7)?,
        output_json: output_json
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?,
        started_at: parse_datetime_column(row, 9)?,
        finished_at: parse_optional_datetime_column(row, 10)?,
    })
}

fn row_to_source_ref(row: &Row<'_>) -> rusqlite::Result<SourceRef> {
    Ok(SourceRef {
        id: row.get(0)?,
        project_id: row.get(1)?,
        thread_id: row.get(2)?,
        source_type: row.get(3)?,
        title: row.get(4)?,
        uri: row.get(5)?,
        trusted_state: row.get(6)?,
        metadata: parse_json_column(row, 7)?,
    })
}

fn row_to_citation(row: &Row<'_>) -> rusqlite::Result<Citation> {
    Ok(Citation {
        id: row.get(0)?,
        run_id: row.get(1)?,
        branch_id: row.get(2)?,
        assistant_message_id: row.get(3)?,
        source_ref_id: row.get(4)?,
        display_number: row.get(5)?,
        quote: row.get(6)?,
        location_label: row.get(7)?,
        source_offset_start: row.get(8)?,
        source_offset_end: row.get(9)?,
        metadata: parse_json_column(row, 10)?,
    })
}

fn parse_datetime_column(row: &Row<'_>, index: usize) -> rusqlite::Result<DateTime<Utc>> {
    let value: String = row.get(index)?;
    parse_datetime(&value)
}

fn parse_optional_datetime_column(
    row: &Row<'_>,
    index: usize,
) -> rusqlite::Result<Option<DateTime<Utc>>> {
    let value: Option<String> = row.get(index)?;
    value.as_deref().map(parse_datetime).transpose()
}

fn parse_datetime(value: &str) -> rusqlite::Result<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))
}

fn parse_json_column(row: &Row<'_>, index: usize) -> rusqlite::Result<Value> {
    let value: String = row.get(index)?;
    serde_json::from_str(&value)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))
}

fn actor_for_role(role: &str) -> LedgerActor {
    match role {
        "user" => LedgerActor::User,
        "assistant" => LedgerActor::Assistant,
        "tool" => LedgerActor::Tool,
        "system" => LedgerActor::System,
        _ => LedgerActor::Agent,
    }
}

#[cfg(test)]
fn message_lifecycle_event_type(value: &str) -> StoreResult<LedgerEventType> {
    match value {
        "message.part_delta" | "part_delta" | "delta" => Ok(LedgerEventType::MessagePartDelta),
        "message.completed" | "completed" | "complete" => Ok(LedgerEventType::MessageCompleted),
        "message.failed" | "failed" | "error" => Ok(LedgerEventType::MessageFailed),
        "message.redacted" | "redacted" => Ok(LedgerEventType::MessageRedacted),
        other => Err(format!("unsupported message event type {other}").into()),
    }
}

#[cfg(test)]
fn default_message_lifecycle_status(event_type: &str) -> Option<String> {
    match event_type {
        "message.part_delta" => Some("running".to_string()),
        "message.completed" => Some("complete".to_string()),
        "message.failed" => Some("failed".to_string()),
        "message.redacted" => Some("redacted".to_string()),
        _ => None,
    }
}

fn clean_required(value: &str, field: &str) -> StoreResult<String> {
    let cleaned = value.trim();
    if cleaned.is_empty() {
        return Err(format!("{field} is required").into());
    }
    Ok(cleaned.to_string())
}

fn clean_optional(value: Option<String>) -> Option<String> {
    value.and_then(|value| {
        let cleaned = value.trim();
        if cleaned.is_empty() {
            None
        } else {
            Some(cleaned.to_string())
        }
    })
}

fn summarize_messages_for_compaction(messages: &[ThreadMessage]) -> String {
    let mut lines = Vec::new();
    for message in messages
        .iter()
        .filter(|message| {
            matches!(message.role.as_str(), "user" | "assistant" | "system")
                && message.source != "compaction"
                && !message.content.trim().is_empty()
        })
        .rev()
        .take(18)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        lines.push(format!(
            "- {}: {}",
            message.role,
            truncate_for_summary(message.content.trim(), 360)
        ));
    }

    if lines.is_empty() {
        return "No prior conversation content was available to summarize.".to_string();
    }

    format!(
        "Compacted summary of {} message{}:\n{}",
        messages.len(),
        if messages.len() == 1 { "" } else { "s" },
        lines.join("\n")
    )
}

fn truncate_for_summary(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        return value.to_string();
    }
    format!(
        "{}...",
        value
            .chars()
            .take(max_chars.saturating_sub(3))
            .collect::<String>()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::{ledger, projection};
    use serde_json::json;

    fn fresh_conn() -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().expect("open in-memory db");
        crate::storage::db::run_migrations(&conn).expect("migrations apply");
        conn
    }

    fn seed_project(conn: &rusqlite::Connection, id: &str) {
        conn.execute(
            "INSERT INTO projects
             (id, name, working_directory, permission_level, created_at, last_activity_at)
             VALUES (?1, ?2, ?3, 'default', ?4, ?4)",
            rusqlite::params![
                id,
                format!("Project {id}"),
                format!("/tmp/{id}"),
                Utc::now().to_rfc3339(),
            ],
        )
        .expect("seed project");
    }

    fn ensure_test_thread(
        conn: &rusqlite::Connection,
        id: &str,
        project_id: Option<&str>,
    ) -> ConversationThread {
        ensure_thread_conn(
            conn,
            EnsureThreadInput {
                id: id.to_string(),
                project_id: project_id.map(str::to_string),
                title: Some(format!("Thread {id}")),
                mode: Some("work".to_string()),
            },
        )
        .expect("ensure thread")
    }

    fn append_user(
        conn: &rusqlite::Connection,
        thread: &ConversationThread,
        id: &str,
        content: &str,
    ) -> ThreadMessage {
        append_message_conn(
            conn,
            AppendMessageInput {
                id: Some(id.to_string()),
                thread_id: thread.id.clone(),
                project_id: thread.project_id.clone(),
                parent_message_id: None,
                use_active_leaf_parent: true,
                role: "user".to_string(),
                mode: "work".to_string(),
                content: content.to_string(),
                content_format: None,
                status: None,
                source: "user".to_string(),
                created_at: None,
                run_id: None,
                retry_of_message_id: None,
                metadata: json!({}),
            },
        )
        .expect("append user")
    }

    fn start_test_run(
        conn: &rusqlite::Connection,
        thread: &ConversationThread,
        user_message: &ThreadMessage,
        id: &str,
    ) -> ThreadRun {
        start_run_conn(
            conn,
            StartRunInput {
                id: Some(id.to_string()),
                thread_id: thread.id.clone(),
                project_id: thread.project_id.clone(),
                user_message_id: user_message.id.clone(),
                mode: thread.mode.clone(),
                provider: Some("openai".to_string()),
                model: Some("gpt-test".to_string()),
                retry_of_run_id: None,
                metadata: json!({}),
            },
        )
        .expect("start run")
    }

    fn ledger_event_count(conn: &rusqlite::Connection, thread_id: &str, event_type: &str) -> i64 {
        conn.query_row(
            "SELECT COUNT(*) FROM conversation_ledger_events
             WHERE thread_id = ?1 AND event_type = ?2",
            rusqlite::params![thread_id, event_type],
            |row| row.get(0),
        )
        .expect("count ledger events")
    }

    #[test]
    fn grounded_evidence_uses_the_openable_source_uri() {
        let evidence = EvidenceRecord {
            source_type: "gr".to_string(),
            location: "https://en.wikipedia.org/wiki/Jannik_Sinner chunk 7".to_string(),
            ..EvidenceRecord::default()
        };

        assert_eq!(
            source_uri_for_evidence(&evidence),
            "https://en.wikipedia.org/wiki/Jannik_Sinner"
        );
    }

    #[test]
    fn final_answer_persists_citations_and_finishes_the_run_atomically() {
        let conn = fresh_conn();
        seed_project(&conn, "project-citations");
        let thread = ensure_test_thread(&conn, "thread-citations", Some("project-citations"));
        let user_message = append_user(
            &conn,
            &thread,
            "message-user-citations",
            "What is the weekly total?",
        );
        let run = start_test_run(&conn, &thread, &user_message, "run-citations");
        let evidence = EvidenceRecord::captured(
            "spreadsheet",
            "Banana_Business_Plan.xlsx",
            "/tmp/project-citations/Banana_Business_Plan.xlsx",
            "sheet_name=Sheet1 cell_ref=B17 display_value=1,270 formula=SUM(B9:B15)",
            Some("1,270"),
            json!({ "modelId": "sheet_model_test" }),
        )
        .expect("capture spreadsheet evidence");
        let mut cell_anchor = evidence.clone();
        cell_anchor.id = "evidence-cell-anchor".to_string();
        cell_anchor.anchor_kind = Some("spreadsheet_cell".to_string());
        cell_anchor.anchor_label = Some("Sheet1!B17".to_string());
        cell_anchor.metadata = json!({
            "anchorSurface": true,
            "anchorKind": "cell",
            "modelId": "sheet_model_test",
        });
        let mut value_anchor = cell_anchor.clone();
        value_anchor.id = "evidence-value-anchor".to_string();
        value_anchor.metadata["anchorKind"] = Value::String("val".to_string());
        let records = vec![evidence, cell_anchor, value_anchor];
        let content = "| Metric | Week 1 total |\n|---|---:|\n| Bananas sold | 1,270 [1] |";

        let persisted = persist_final_answer_conn(&conn, &thread.id, &run.id, content, &records)
            .expect("persist final answer");

        assert!(persisted.citations_persisted);
        let assistant_message = get_message_conn(&conn, &persisted.message_id)
            .expect("load assistant message")
            .expect("assistant message exists");
        assert_eq!(assistant_message.content, content);
        let finished_run = get_run_conn(&conn, &run.id)
            .expect("load finished run")
            .expect("finished run exists");
        assert_eq!(finished_run.status, "complete");
        assert_eq!(
            finished_run.assistant_message_id,
            Some(assistant_message.id.clone())
        );
        let citations = list_citations_for_message_conn(&conn, &assistant_message.id)
            .expect("list persisted citations");
        assert_eq!(citations.len(), 3);
        assert_eq!(citations[0].display_number, 1);
        assert_eq!(citations[0].metadata["sourceType"], "spreadsheet");
        assert_eq!(citations[0].metadata["modelId"], "sheet_model_test");
        let anchor_kinds = citations
            .iter()
            .filter_map(|citation| {
                citation.metadata["anchorSurface"]
                    .as_bool()
                    .filter(|enabled| *enabled)
                    .and_then(|_| citation.metadata["anchorKind"].as_str())
            })
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(
            anchor_kinds,
            std::collections::HashSet::from(["cell", "val"])
        );
    }

    #[test]
    fn terminal_run_persistence_is_atomic_and_idempotent() {
        let conn = fresh_conn();
        let thread = ensure_test_thread(&conn, "thread-terminal", None);
        let user_message = append_user(&conn, &thread, "message-user-terminal", "Please run it");
        let run = start_test_run(&conn, &thread, &user_message, "run-terminal");
        let input = PersistRunTerminalInput {
            run_id: run.id.clone(),
            status: "failed".to_string(),
            message: Some(TerminalAssistantMessage {
                content: "The run could not be completed.".to_string(),
                metadata: json!({ "failureKind": "provider" }),
            }),
            citations: Vec::new(),
            error_code: Some("provider_failed".to_string()),
            error_message: Some("Provider unavailable".to_string()),
        };

        let first = persist_run_terminal_conn(&conn, input.clone()).expect("persist terminal run");
        let second = persist_run_terminal_conn(&conn, input).expect("repeat terminal request");

        assert!(first.changed);
        assert!(!second.changed);
        assert_eq!(first.run.status, "failed");
        assert_eq!(first.run.error_code.as_deref(), Some("provider_failed"));
        assert_eq!(first.message, second.message);
        assert_eq!(
            load_transcript_conn(&conn, &thread.id, Some(50))
                .expect("load transcript")
                .iter()
                .filter(|message| message.role == "assistant")
                .count(),
            1
        );
    }

    #[test]
    fn a_limit_handoff_keeps_evidence_without_completing_and_can_resume() {
        let conn = fresh_conn();
        let thread = ensure_test_thread(&conn, "thread-limit", None);
        let user = append_user(&conn, &thread, "user-limit", "Investigate the source");
        let run = start_test_run(&conn, &thread, &user, "run-limit");
        let evidence = EvidenceRecord::captured(
            "text",
            "source.txt",
            "/tmp/synthetic/source.txt",
            "line 1",
            Some("Synthetic source"),
            json!({}),
        )
        .unwrap();
        let input = PersistRunTerminalInput {
            run_id: run.id.clone(),
            status: "failed".into(),
            message: Some(TerminalAssistantMessage {
                content: "Run incomplete: source read [1], analysis remains.".into(),
                metadata: json!({"incomplete":true,"limitReason":"max_iterations"}),
            }),
            citations: vec![evidence],
            error_code: Some("max_iterations".into()),
            error_message: Some("Turn limit".into()),
        };
        let first = persist_run_terminal_conn(&conn, input.clone()).unwrap();
        let repeated = persist_run_terminal_conn(&conn, input).unwrap();
        assert_eq!(first.run.status, "failed");
        assert_eq!(first.run.error_code.as_deref(), Some("max_iterations"));
        assert_eq!(first.citations.len(), 1);
        assert_eq!(first.message, repeated.message);
        assert!(!repeated.changed);
        let follow_up = append_user(&conn, &thread, "user-continue", "Continue the analysis");
        let next = start_test_run(&conn, &thread, &follow_up, "run-continue");
        assert_eq!(next.status, "running");
        assert_eq!(
            load_transcript_conn(&conn, &thread.id, Some(50))
                .unwrap()
                .iter()
                .filter(|message| message.role == "assistant")
                .count(),
            1
        );
    }

    #[test]
    fn cancelled_run_needs_no_synthetic_assistant_message() {
        let conn = fresh_conn();
        let thread = ensure_test_thread(&conn, "thread-cancelled", None);
        let user_message = append_user(&conn, &thread, "message-user-cancelled", "Please stop");
        let run = start_test_run(&conn, &thread, &user_message, "run-cancelled");

        let persisted = persist_run_terminal_conn(
            &conn,
            PersistRunTerminalInput {
                run_id: run.id,
                status: "cancelled".to_string(),
                message: None,
                citations: Vec::new(),
                error_code: Some("user_stop".to_string()),
                error_message: Some("Stopped by user.".to_string()),
            },
        )
        .expect("persist cancelled run");

        assert!(persisted.changed);
        assert_eq!(persisted.run.status, "cancelled");
        assert!(persisted.message.is_none());
        assert!(persisted.run.assistant_message_id.is_none());
    }

    #[test]
    fn ledger_append_allocates_monotonic_thread_sequences() {
        let conn = fresh_conn();
        let thread = ensure_test_thread(&conn, "thread-ledger-seq", None);

        let first = ledger::append_event_conn(
            &conn,
            NewLedgerEvent {
                id: Some("evt-seq-1".to_string()),
                thread_id: thread.id.clone(),
                branch_id: thread.active_branch_id.clone(),
                run_id: None,
                parent_event_id: None,
                causal_event_id: None,
                event_type: LedgerEventType::LegacyUnknown,
                actor: LedgerActor::System,
                status: Some("complete".to_string()),
                occurred_at: None,
                payload: json!({ "n": 1 }),
            },
        )
        .expect("append first");
        let second = ledger::append_event_conn(
            &conn,
            NewLedgerEvent {
                id: Some("evt-seq-2".to_string()),
                thread_id: thread.id.clone(),
                branch_id: thread.active_branch_id.clone(),
                run_id: None,
                parent_event_id: None,
                causal_event_id: None,
                event_type: LedgerEventType::LegacyUnknown,
                actor: LedgerActor::System,
                status: Some("complete".to_string()),
                occurred_at: None,
                payload: json!({ "n": 2 }),
            },
        )
        .expect("append second");

        assert_eq!(second.sequence, first.sequence + 1);
    }

    #[test]
    fn ledger_append_is_idempotent_and_rejects_payload_mismatch() {
        let conn = fresh_conn();
        let thread = ensure_test_thread(&conn, "thread-ledger-idempotent", None);
        let event = NewLedgerEvent {
            id: Some("evt-idempotent".to_string()),
            thread_id: thread.id.clone(),
            branch_id: thread.active_branch_id.clone(),
            run_id: None,
            parent_event_id: None,
            causal_event_id: None,
            event_type: LedgerEventType::LegacyUnknown,
            actor: LedgerActor::System,
            status: Some("complete".to_string()),
            occurred_at: None,
            payload: json!({ "stable": true }),
        };
        let first = ledger::append_event_conn(&conn, event.clone()).expect("append event");
        let duplicate = ledger::append_event_conn(&conn, event).expect("idempotent append");
        assert_eq!(duplicate.id, first.id);
        assert_eq!(duplicate.payload_sha256, first.payload_sha256);

        let mismatch = ledger::append_event_conn(
            &conn,
            NewLedgerEvent {
                id: Some("evt-idempotent".to_string()),
                thread_id: thread.id.clone(),
                branch_id: thread.active_branch_id.clone(),
                run_id: None,
                parent_event_id: None,
                causal_event_id: None,
                event_type: LedgerEventType::LegacyUnknown,
                actor: LedgerActor::System,
                status: Some("complete".to_string()),
                occurred_at: None,
                payload: json!({ "stable": false }),
            },
        );
        assert!(mismatch.is_err());
    }

    #[test]
    fn new_thread_creates_default_branch_projection() {
        let conn = fresh_conn();
        let thread = ensure_test_thread(&conn, "thread-branch", None);
        let branch_id = ledger::default_branch_id(&thread.id);

        assert_eq!(thread.active_branch_id.as_deref(), Some(branch_id.as_str()));
        assert!(ledger::get_branch_conn(&conn, &branch_id)
            .expect("load branch")
            .is_some());
        assert_eq!(ledger_event_count(&conn, &thread.id, "thread.created"), 1);
        assert_eq!(ledger_event_count(&conn, &thread.id, "branch.created"), 1);
    }

    #[test]
    fn ensure_thread_backfills_missing_default_branch_once() {
        let conn = fresh_conn();
        let thread = ensure_test_thread(&conn, "thread-missing-branch", None);
        let branch_id = ledger::default_branch_id(&thread.id);
        conn.execute("DELETE FROM thread_branches WHERE id = ?1", [&branch_id])
            .expect("delete branch projection");
        conn.execute(
            "DELETE FROM conversation_ledger_events
             WHERE thread_id = ?1 AND event_type = 'branch.created'",
            [&thread.id],
        )
        .expect("delete branch event");
        conn.execute(
            "UPDATE workroom_threads SET active_branch_id = NULL WHERE id = ?1",
            [&thread.id],
        )
        .expect("clear active branch");

        ensure_thread_conn(
            &conn,
            EnsureThreadInput {
                id: thread.id.clone(),
                project_id: thread.project_id.clone(),
                title: Some(thread.title.clone()),
                mode: Some(thread.mode.clone()),
            },
        )
        .expect("ensure once");
        ensure_thread_conn(
            &conn,
            EnsureThreadInput {
                id: thread.id.clone(),
                project_id: thread.project_id.clone(),
                title: Some(thread.title.clone()),
                mode: Some(thread.mode.clone()),
            },
        )
        .expect("ensure twice");

        assert!(ledger::get_branch_conn(&conn, &branch_id)
            .expect("load branch")
            .is_some());
        assert_eq!(ledger_event_count(&conn, &thread.id, "branch.created"), 1);
    }

    /// Restoring a task's mode ensures its thread on every activation. On an
    /// existing, intact thread that is a READ: it must not append a ledger
    /// event, bump `updatedAt`, or rename the thread when no title is given.
    #[test]
    fn ensuring_an_existing_thread_twice_appends_no_ledger_event() {
        let conn = fresh_conn();
        let thread = ensure_test_thread(&conn, "thread-restore", None);
        let events_before: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM conversation_ledger_events WHERE thread_id = ?1",
                [&thread.id],
                |row| row.get(0),
            )
            .expect("count events");

        for title in [Some(thread.title.clone()), None] {
            let restored = ensure_thread_conn(
                &conn,
                EnsureThreadInput {
                    id: thread.id.clone(),
                    project_id: thread.project_id.clone(),
                    title,
                    mode: Some("code".to_string()),
                },
            )
            .expect("restore");
            assert_eq!(restored.title, thread.title);
            assert_eq!(restored.mode, thread.mode, "ensure keeps the stored mode");
            assert_eq!(restored.updated_at, thread.updated_at);
        }

        let events_after: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM conversation_ledger_events WHERE thread_id = ?1",
                [&thread.id],
                |row| row.get(0),
            )
            .expect("count events");
        assert_eq!(events_after, events_before, "a restore wrote to the ledger");

        // A real change still records: a renamed task syncs its thread title.
        let renamed = ensure_thread_conn(
            &conn,
            EnsureThreadInput {
                id: thread.id.clone(),
                project_id: thread.project_id.clone(),
                title: Some("Renamed task".to_string()),
                mode: None,
            },
        )
        .expect("rename through ensure");
        assert_eq!(renamed.title, "Renamed task");
        assert_eq!(ledger_event_count(&conn, &thread.id, "thread.ensured"), 1);
    }

    #[test]
    fn append_message_appends_ledger_event_and_updates_message_projection() {
        let conn = fresh_conn();
        let thread = ensure_test_thread(&conn, "thread-message-event", None);
        let message = append_user(&conn, &thread, "msg-ledger", "Hello ledger");

        assert_eq!(message.branch_id, thread.active_branch_id);
        assert_eq!(ledger_event_count(&conn, &thread.id, "message.appended"), 1);
        let payload: String = conn
            .query_row(
                "SELECT payload_json FROM conversation_ledger_events
                 WHERE thread_id = ?1 AND event_type = 'message.appended'",
                [&thread.id],
                |row| row.get(0),
            )
            .expect("load payload");
        assert!(payload.contains("\"messageId\":\"msg-ledger\""));
    }

    #[test]
    fn projection_rebuild_uses_event_timestamp_for_legacy_thread_payloads() {
        let conn = fresh_conn();
        let occurred_at = chrono::DateTime::parse_from_rfc3339("2026-06-27T09:00:00Z")
            .expect("parse fixed timestamp")
            .with_timezone(&Utc);
        conn.execute(
            "INSERT INTO workroom_threads
             (id, project_id, title, mode, pinned, sort_order, created_at, updated_at)
             VALUES ('thread-legacy-no-created-at', NULL, 'Stale projection', 'work', 0, 0.0, ?1, ?1)",
            ["2026-01-01T00:00:00Z"],
        )
        .expect("seed legacy thread projection row");

        ledger::append_event_conn(
            &conn,
            NewLedgerEvent {
                id: Some("evt-legacy-thread-no-created-at".to_string()),
                thread_id: "thread-legacy-no-created-at".to_string(),
                branch_id: None,
                run_id: None,
                parent_event_id: None,
                causal_event_id: None,
                event_type: LedgerEventType::ThreadCreated,
                actor: LedgerActor::System,
                status: Some("complete".to_string()),
                occurred_at: Some(occurred_at),
                payload: json!({
                    "threadId": "thread-legacy-no-created-at",
                    "projectId": null,
                    "title": "Legacy thread",
                    "mode": "work",
                    "pinned": false,
                    "sortOrder": 0.0,
                    "updatedAt": "2026-06-27T09:00:00Z",
                    "archivedAt": null,
                    "activeBranchId": null,
                    "activeLeafMessageId": null,
                    "lastRunId": null,
                }),
            },
        )
        .expect("append legacy thread event");

        projection::rebuild_thread_projection_conn(&conn, "thread-legacy-no-created-at")
            .expect("rebuild legacy thread payload");
        let thread = get_thread_conn(&conn, "thread-legacy-no-created-at")
            .expect("load rebuilt legacy thread")
            .expect("legacy thread projected");

        assert_eq!(thread.created_at, occurred_at);
        assert_eq!(thread.title, "Legacy thread");
    }

    #[test]
    fn projection_rebuild_uses_event_timestamp_for_legacy_message_payloads() {
        let conn = fresh_conn();
        let thread = ensure_test_thread(&conn, "thread-legacy-message-timestamp", None);
        let branch_id = thread
            .active_branch_id
            .clone()
            .expect("thread has default branch");
        let occurred_at = chrono::DateTime::parse_from_rfc3339("2026-06-27T10:00:00Z")
            .expect("parse fixed timestamp")
            .with_timezone(&Utc);

        ledger::append_event_conn(
            &conn,
            NewLedgerEvent {
                id: Some("evt-legacy-message-no-created-at".to_string()),
                thread_id: thread.id.clone(),
                branch_id: Some(branch_id.clone()),
                run_id: None,
                parent_event_id: None,
                causal_event_id: None,
                event_type: LedgerEventType::MessageAppended,
                actor: LedgerActor::User,
                status: Some("complete".to_string()),
                occurred_at: Some(occurred_at),
                payload: json!({
                    "messageId": "msg-legacy-no-created-at",
                    "threadId": thread.id,
                    "projectId": thread.project_id,
                    "parentMessageId": null,
                    "branchId": branch_id,
                    "role": "user",
                    "mode": "work",
                    "contentFormat": "markdown",
                    "content": "Legacy payload",
                    "status": "complete",
                    "source": "user",
                    "runId": null,
                    "retryOfMessageId": null,
                    "metadata": {},
                }),
            },
        )
        .expect("append legacy message event");

        projection::rebuild_thread_projection_conn(&conn, &thread.id)
            .expect("rebuild legacy message payload");
        let message = get_message_conn(&conn, "msg-legacy-no-created-at")
            .expect("load rebuilt legacy message")
            .expect("legacy message projected");

        assert_eq!(message.created_at, occurred_at);
        assert_eq!(message.content, "Legacy payload");
    }

    #[test]
    fn projection_rebuild_uses_ledger_envelope_for_legacy_message_payloads() {
        let conn = fresh_conn();
        let thread = ensure_test_thread(&conn, "thread-legacy-message-envelope", None);
        let branch_id = thread
            .active_branch_id
            .clone()
            .expect("thread has default branch");
        let occurred_at = chrono::DateTime::parse_from_rfc3339("2026-06-27T10:30:00Z")
            .expect("parse fixed timestamp")
            .with_timezone(&Utc);

        ledger::append_event_conn(
            &conn,
            NewLedgerEvent {
                id: Some("evt-legacy-message-envelope".to_string()),
                thread_id: thread.id.clone(),
                branch_id: Some(branch_id.clone()),
                run_id: None,
                parent_event_id: None,
                causal_event_id: None,
                event_type: LedgerEventType::MessageAppended,
                actor: LedgerActor::User,
                status: Some("complete".to_string()),
                occurred_at: Some(occurred_at),
                payload: json!({
                    "messageId": "msg-legacy-envelope",
                    "role": "user",
                    "mode": "work",
                    "content": "Legacy envelope payload",
                }),
            },
        )
        .expect("append legacy envelope message event");

        projection::rebuild_thread_projection_conn(&conn, &thread.id)
            .expect("rebuild legacy envelope message payload");
        let message = get_message_conn(&conn, "msg-legacy-envelope")
            .expect("load rebuilt legacy envelope message")
            .expect("legacy envelope message projected");

        assert_eq!(message.thread_id, thread.id);
        assert_eq!(message.branch_id.as_deref(), Some(branch_id.as_str()));
        assert_eq!(message.created_at, occurred_at);
        assert_eq!(message.content, "Legacy envelope payload");
    }

    /// Every ledger append used to clear the thread's projection and replay
    /// its ENTIRE history, because migration 67's trigger deletes the stamp
    /// on any write, so the fast path could never hit on the write path.
    /// Cost over a thread's life was quadratic, under the database lock.
    #[test]
    fn appending_an_event_advances_the_projection_without_a_full_rebuild() {
        let conn = fresh_conn();
        let thread = ensure_test_thread(&conn, "thread-incremental", None);

        // Build some history, then confirm the projection is stamped current.
        for index in 0..5 {
            append_user(
                &conn,
                &thread,
                &format!("msg-incremental-{index}"),
                &format!("message {index}"),
            );
            repair_thread_projection_conn(&conn, &thread.id).expect("projection repairs");
        }

        let count_messages = |thread_id: &str| -> i64 {
            conn.query_row(
                "SELECT COUNT(*) FROM thread_messages WHERE thread_id = ?1",
                [thread_id],
                |row| row.get(0),
            )
            .expect("count messages")
        };
        assert_eq!(count_messages(&thread.id), 5);

        // Assert inside the append, not only the next read: the old test
        // missed a full rebuild hidden inside append_user's own repair.
        conn.execute_batch(
            "CREATE TEMP TRIGGER forbid_full_projection_rebuild
             BEFORE DELETE ON thread_messages BEGIN
                SELECT RAISE(ABORT, 'normal append must not clear the projection');
             END;",
        )
        .unwrap();
        for index in 5..25 {
            append_user(
                &conn,
                &thread,
                &format!("msg-incremental-{index}"),
                &format!("message {index}"),
            );
        }
        let report = repair_thread_projection_conn(&conn, &thread.id).expect("projection repairs");
        assert!(
            report.is_none(),
            "an append with a surviving stamp must advance, not replay the whole thread"
        );

        assert_eq!(
            count_messages(&thread.id),
            25,
            "the incremental path must produce the same projection a rebuild would"
        );
    }

    fn rename_ledger_event(thread: &ConversationThread, id: &str, title: &str) -> NewLedgerEvent {
        NewLedgerEvent {
            id: Some(id.into()),
            thread_id: thread.id.clone(),
            branch_id: thread.active_branch_id.clone(),
            run_id: None,
            parent_event_id: None,
            causal_event_id: None,
            event_type: LedgerEventType::ThreadRenamed,
            actor: LedgerActor::User,
            status: Some("complete".into()),
            occurred_at: None,
            payload: json!({"threadId": thread.id, "nextTitle": title, "updatedAt": Utc::now()}),
        }
    }

    #[test]
    fn canonical_appends_retain_only_the_prior_watermark_and_preserve_drift_detection() {
        let conn = fresh_conn();
        let thread = ensure_test_thread(&conn, "watermark-prefix", None);
        let watermark = || {
            conn.query_row(
            "SELECT last_ledger_sequence FROM conversation_projection_state WHERE thread_id = ?1",
            [&thread.id], |row| row.get::<_, i64>(0),
        ).optional().unwrap()
        };
        let before = watermark().unwrap();
        for (id, title) in [("rename-one", "First"), ("rename-two", "Second")] {
            let event =
                ledger::append_event_conn(&conn, rename_ledger_event(&thread, id, title)).unwrap();
            assert!(event.sequence > before);
            assert_eq!(
                watermark(),
                Some(before),
                "an unapplied append must not advance the watermark"
            );
        }
        assert!(repair_thread_projection_conn(&conn, &thread.id)
            .unwrap()
            .is_none());
        assert_eq!(
            get_thread_conn(&conn, &thread.id).unwrap().unwrap().title,
            "Second"
        );

        conn.execute(
            "UPDATE workroom_threads SET title = 'Corrupted' WHERE id = ?1",
            [&thread.id],
        )
        .unwrap();
        assert_eq!(watermark(), None);
        ledger::append_event_conn(
            &conn,
            rename_ledger_event(&thread, "rename-after-drift", "Third"),
        )
        .unwrap();
        assert_eq!(
            watermark(),
            None,
            "a canonical append cannot bless previously invalidated state"
        );
        assert!(repair_thread_projection_conn(&conn, &thread.id)
            .unwrap()
            .is_some());
        assert_eq!(
            get_thread_conn(&conn, &thread.id).unwrap().unwrap().title,
            "Third"
        );
    }

    #[test]
    fn failed_watermark_restore_rolls_back_the_ledger_append_atomically() {
        let conn = fresh_conn();
        let thread = ensure_test_thread(&conn, "watermark-rollback", None);
        let before = ledger::list_thread_ledger_events_conn(&conn, &thread.id).unwrap();
        conn.execute_batch(
            "CREATE TEMP TRIGGER reject_watermark BEFORE INSERT ON conversation_projection_state
             BEGIN SELECT RAISE(ABORT, 'injected watermark failure'); END;",
        )
        .unwrap();
        let result = ledger::append_event_conn(
            &conn,
            rename_ledger_event(&thread, "must-rollback", "Not committed"),
        );
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("injected watermark failure"));
        assert_eq!(
            ledger::list_thread_ledger_events_conn(&conn, &thread.id).unwrap(),
            before
        );
        assert!(
            repair_thread_projection_conn(&conn, &thread.id)
                .unwrap()
                .is_none(),
            "prior stamp survives rollback"
        );
    }

    #[test]
    fn canonical_append_supports_backfill_before_projection_state_migration() {
        let conn = fresh_conn();
        let thread = ensure_test_thread(&conn, "pre-watermark-migration", None);
        conn.execute_batch(
            "DROP TRIGGER trg_proj_dirty_conversation_ledger_events_insert;
             DROP TRIGGER trg_proj_dirty_conversation_ledger_events_update;
             DROP TRIGGER trg_proj_dirty_conversation_ledger_events_delete;
             DROP TABLE conversation_projection_state;",
        )
        .unwrap();
        let event = ledger::append_event_conn(
            &conn,
            rename_ledger_event(&thread, "pre67-append", "Backfilled"),
        )
        .unwrap();
        assert_eq!(event.id, "pre67-append");
        assert!(ledger::get_ledger_event_conn(&conn, &event.id)
            .unwrap()
            .is_some());
    }

    /// Manual measurement, not a wall-time CI assertion. Force the old
    /// missing-watermark fallback in one identical long thread, then compare
    /// append cost and require both projections to retain every event.
    #[test]
    #[ignore = "manual long-thread projection timing probe"]
    fn long_thread_projection_append_timing_probe() {
        const HISTORY: usize = 1000;
        const APPENDS: usize = 100;
        for force_rebuild in [false, true] {
            let conn = fresh_conn();
            let thread = ensure_test_thread(&conn, "projection-timing", None);
            let message = append_user(&conn, &thread, "timing-user", "Work on the model");
            let run = start_test_run(&conn, &thread, &message, "timing-run");
            let append = |index| {
                append_run_event_conn(
                    &conn,
                    AppendRunEventInput {
                        id: Some(format!("timing-event-{index}")),
                        run_id: run.id.clone(),
                        thread_id: thread.id.clone(),
                        sequence: None,
                        event_type: "progress".into(),
                        summary: "Working".into(),
                        detail: json!({"contentPreview": "evidence ".repeat(128)}),
                        group_id: None,
                        parent_event_id: None,
                        started_at: None,
                        finished_at: None,
                        status: Some("complete".into()),
                    },
                )
                .unwrap();
            };
            for index in 0..HISTORY {
                append(index);
            }
            let start = std::time::Instant::now();
            for index in HISTORY..HISTORY + APPENDS {
                if force_rebuild {
                    conn.execute(
                        "DELETE FROM conversation_projection_state WHERE thread_id = ?1",
                        [&thread.id],
                    )
                    .unwrap();
                }
                append(index);
            }
            let elapsed = start.elapsed();
            assert_eq!(
                load_run_events_conn(&conn, &run.id).unwrap().len(),
                HISTORY + APPENDS
            );
            eprintln!("projection_append_timing history={HISTORY} appends={APPENDS} force_rebuild={force_rebuild} elapsed_ms={:.3} per_append_ms={:.3}", elapsed.as_secs_f64() * 1000.0, elapsed.as_secs_f64() * 1000.0 / APPENDS as f64);
        }
    }

    #[test]
    fn projection_rebuild_uses_event_timestamp_for_legacy_run_start_payloads() {
        let conn = fresh_conn();
        let thread = ensure_test_thread(&conn, "thread-legacy-run-start", None);
        let branch_id = thread
            .active_branch_id
            .clone()
            .expect("thread has default branch");
        let user_message = append_user(&conn, &thread, "msg-legacy-run-start", "Run it");
        let occurred_at = chrono::DateTime::parse_from_rfc3339("2026-06-27T10:45:00Z")
            .expect("parse fixed timestamp")
            .with_timezone(&Utc);

        ledger::append_event_conn(
            &conn,
            NewLedgerEvent {
                id: Some("evt-legacy-run-start-no-started-at".to_string()),
                thread_id: thread.id.clone(),
                branch_id: Some(branch_id.clone()),
                run_id: Some("run-legacy-no-started-at".to_string()),
                parent_event_id: None,
                causal_event_id: None,
                event_type: LedgerEventType::RunStarted,
                actor: LedgerActor::System,
                status: Some("running".to_string()),
                occurred_at: Some(occurred_at),
                payload: json!({
                    "runId": "run-legacy-no-started-at",
                    "userMessageId": user_message.id,
                    "mode": "work",
                    "provider": "test",
                    "model": "test-model",
                    "status": "running",
                }),
            },
        )
        .expect("append legacy run start event");

        projection::rebuild_thread_projection_conn(&conn, &thread.id)
            .expect("rebuild legacy run start payload");
        let run = get_run_conn(&conn, "run-legacy-no-started-at")
            .expect("load rebuilt legacy run")
            .expect("legacy run projected");

        assert_eq!(run.thread_id, thread.id);
        assert_eq!(run.branch_id.as_deref(), Some(branch_id.as_str()));
        assert_eq!(run.started_at, occurred_at);
    }

    #[test]
    fn projection_rebuild_uses_ledger_envelope_for_legacy_run_event_payloads() {
        let conn = fresh_conn();
        let thread = ensure_test_thread(&conn, "thread-legacy-run-event-envelope", None);
        let user_message = append_user(&conn, &thread, "msg-legacy-run-event-envelope", "Run it");
        let run = start_test_run(
            &conn,
            &thread,
            &user_message,
            "run-legacy-run-event-envelope",
        );
        let occurred_at = chrono::DateTime::parse_from_rfc3339("2026-06-27T11:15:00Z")
            .expect("parse fixed timestamp")
            .with_timezone(&Utc);

        ledger::append_event_conn(
            &conn,
            NewLedgerEvent {
                id: Some("evt-legacy-run-event-envelope".to_string()),
                thread_id: thread.id.clone(),
                branch_id: run.branch_id.clone(),
                run_id: Some(run.id.clone()),
                parent_event_id: None,
                causal_event_id: None,
                event_type: LedgerEventType::Custom("run_event.thinking".to_string()),
                actor: LedgerActor::Agent,
                status: Some("complete".to_string()),
                occurred_at: Some(occurred_at),
                payload: json!({
                    "summary": "Recovered from the ledger envelope",
                    "detail": { "phase": "legacy" },
                }),
            },
        )
        .expect("append legacy run event envelope");

        projection::rebuild_thread_projection_conn(&conn, &thread.id)
            .expect("rebuild legacy run event envelope");
        let event = get_run_event_conn(&conn, "evt-legacy-run-event-envelope")
            .expect("load rebuilt legacy run event")
            .expect("legacy run event projected");

        assert_eq!(event.run_id, run.id);
        assert_eq!(event.thread_id, thread.id);
        assert_eq!(event.sequence, 5);
        assert_eq!(event.event_type, "thinking");
        assert_eq!(event.started_at, occurred_at);
        assert_eq!(event.summary, "Recovered from the ledger envelope");
    }

    #[test]
    fn projection_rebuild_keeps_legacy_output_created_run_activity() {
        let conn = fresh_conn();
        let thread = ensure_test_thread(&conn, "thread-legacy-output-run-event", None);
        let user_message = append_user(&conn, &thread, "msg-legacy-output-run-event", "Run it");
        let run = start_test_run(&conn, &thread, &user_message, "run-legacy-output-run-event");
        let branch_id = run.branch_id.clone();
        let occurred_at = chrono::DateTime::parse_from_rfc3339("2026-06-27T11:00:00Z")
            .expect("parse fixed timestamp")
            .with_timezone(&Utc);

        ledger::append_event_conn(
            &conn,
            NewLedgerEvent {
                id: Some("evt-legacy-output-created-run-activity".to_string()),
                thread_id: thread.id.clone(),
                branch_id,
                run_id: Some(run.id.clone()),
                parent_event_id: None,
                causal_event_id: None,
                event_type: LedgerEventType::OutputCreated,
                actor: LedgerActor::Agent,
                status: Some("complete".to_string()),
                occurred_at: Some(occurred_at),
                payload: json!({
                    "eventId": "event-legacy-output-created",
                    "threadId": thread.id,
                    "branchId": run.branch_id,
                    "runId": run.id,
                    "sequence": 2,
                    "eventType": "output_created",
                    "summary": "Assistant response ready",
                    "detail": { "contentChars": 42 },
                    "groupId": null,
                    "parentEventId": null,
                    "startedAt": occurred_at,
                    "finishedAt": occurred_at,
                    "status": "complete",
                }),
            },
        )
        .expect("append legacy output run activity");

        projection::rebuild_thread_projection_conn(&conn, &thread.id)
            .expect("rebuild legacy output run activity");

        assert_eq!(
            conn.query_row(
                "SELECT COUNT(*) FROM thread_outputs WHERE thread_id = ?1",
                [&thread.id],
                |row| row.get::<_, i64>(0),
            )
            .expect("count outputs"),
            0
        );
        let event = get_run_event_conn(&conn, "event-legacy-output-created")
            .expect("load projected run event")
            .expect("run event projected");
        assert_eq!(event.event_type, "output_created");
        assert_eq!(event.summary, "Assistant response ready");
    }

    #[test]
    fn output_created_run_activity_uses_run_event_ledger_namespace() {
        let conn = fresh_conn();
        let thread = ensure_test_thread(&conn, "thread-output-created-run-event", None);
        let user_message = append_user(&conn, &thread, "msg-output-created-run-event", "Run it");
        let run = start_test_run(
            &conn,
            &thread,
            &user_message,
            "run-output-created-run-event",
        );

        append_run_event_conn(
            &conn,
            AppendRunEventInput {
                id: Some("event-output-created-run-event".to_string()),
                run_id: run.id.clone(),
                thread_id: thread.id.clone(),
                sequence: None,
                event_type: "output_created".to_string(),
                summary: "Assistant response ready".to_string(),
                detail: json!({ "contentChars": 42 }),
                group_id: None,
                parent_event_id: None,
                started_at: None,
                finished_at: None,
                status: None,
            },
        )
        .expect("append output_created run activity");

        let event_type: String = conn
            .query_row(
                "SELECT event_type
                 FROM conversation_ledger_events
                 WHERE json_extract(payload_json, '$.eventId') = 'event-output-created-run-event'",
                [],
                |row| row.get(0),
            )
            .expect("load ledger event type");
        assert_eq!(event_type, "run_event.output_created");
        assert_eq!(
            conn.query_row(
                "SELECT COUNT(*) FROM thread_outputs WHERE thread_id = ?1",
                [&thread.id],
                |row| row.get::<_, i64>(0),
            )
            .expect("count outputs"),
            0
        );
    }

    #[test]
    fn message_lifecycle_events_update_projection_without_rewriting_redactions() {
        let conn = fresh_conn();
        let thread = ensure_test_thread(&conn, "thread-message-lifecycle", None);
        let running = append_message_conn(
            &conn,
            AppendMessageInput {
                id: Some("msg-streaming".to_string()),
                thread_id: thread.id.clone(),
                project_id: thread.project_id.clone(),
                parent_message_id: None,
                use_active_leaf_parent: true,
                role: "assistant".to_string(),
                mode: "work".to_string(),
                content: String::new(),
                content_format: None,
                status: Some("running".to_string()),
                source: "agent".to_string(),
                created_at: None,
                run_id: None,
                retry_of_message_id: None,
                metadata: json!({}),
            },
        )
        .expect("append running message");

        record_message_event_conn(
            &conn,
            RecordMessageEventInput {
                id: Some("evt-msg-delta".to_string()),
                thread_id: thread.id.clone(),
                message_id: running.id.clone(),
                event_type: "message.part_delta".to_string(),
                part_id: Some("part-1".to_string()),
                sequence: Some(1),
                content_delta: Some("Hello".to_string()),
                content: None,
                status: None,
                error_message: None,
                metadata: Value::Null,
            },
        )
        .expect("record delta");
        let completed = record_message_event_conn(
            &conn,
            RecordMessageEventInput {
                id: Some("evt-msg-complete".to_string()),
                thread_id: thread.id.clone(),
                message_id: running.id.clone(),
                event_type: "message.completed".to_string(),
                part_id: None,
                sequence: None,
                content_delta: None,
                content: Some("Hello world".to_string()),
                status: None,
                error_message: None,
                metadata: json!({ "final": true }),
            },
        )
        .expect("record completion");
        record_message_event_conn(
            &conn,
            RecordMessageEventInput {
                id: Some("evt-msg-redacted".to_string()),
                thread_id: thread.id.clone(),
                message_id: running.id.clone(),
                event_type: "message.redacted".to_string(),
                part_id: None,
                sequence: None,
                content_delta: None,
                content: Some("[redacted]".to_string()),
                status: None,
                error_message: Some("test tombstone".to_string()),
                metadata: json!({ "reason": "test" }),
            },
        )
        .expect("record redaction tombstone");

        let projected = get_message_conn(&conn, &completed.id)
            .expect("load message")
            .expect("message exists");
        assert_eq!(projected.content, "Hello world");
        assert_eq!(projected.status, "complete");
        assert_eq!(projected.metadata["final"], true);
        assert_eq!(
            ledger_event_count(&conn, &thread.id, "message.part_delta"),
            1
        );
        assert_eq!(ledger_event_count(&conn, &thread.id, "message.redacted"), 1);

        projection::rebuild_thread_projection_conn(&conn, &thread.id)
            .expect("rebuild message lifecycle");
        assert_eq!(
            get_message_conn(&conn, &completed.id)
                .expect("load rebuilt message")
                .expect("rebuilt message")
                .content,
            "Hello world"
        );
    }

    #[test]
    fn mode_change_appends_event_without_message_or_run() {
        let conn = fresh_conn();
        let thread = ensure_test_thread(&conn, "thread-mode", None);
        let message_count_before = message_count_conn(&conn, &thread.id).expect("message count");
        let run_count_before: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM thread_runs WHERE thread_id = ?1",
                [&thread.id],
                |row| row.get(0),
            )
            .expect("run count");

        let updated = set_thread_mode_conn(
            &conn,
            SetThreadModeInput {
                thread_id: thread.id.clone(),
                mode: "grounded_research".to_string(),
            },
        )
        .expect("set mode");

        assert_eq!(updated.mode, "grounded_research");
        assert_eq!(
            message_count_conn(&conn, &thread.id).expect("message count"),
            message_count_before
        );
        let run_count_after: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM thread_runs WHERE thread_id = ?1",
                [&thread.id],
                |row| row.get(0),
            )
            .expect("run count");
        assert_eq!(run_count_after, run_count_before);
        assert_eq!(
            ledger_event_count(&conn, &thread.id, "thread.mode_changed"),
            1
        );
    }

    #[test]
    fn append_and_load_preserves_order_and_parent_links() {
        let conn = fresh_conn();
        seed_project(&conn, "project-a");
        let thread = ensure_test_thread(&conn, "thread-a", Some("project-a"));
        let first = append_user(&conn, &thread, "msg-1", "First");
        let second = append_user(&conn, &thread, "msg-2", "Second");

        assert_eq!(second.parent_message_id.as_deref(), Some(first.id.as_str()));

        let transcript = load_transcript_conn(&conn, &thread.id, None).expect("load transcript");
        assert_eq!(
            transcript
                .iter()
                .map(|message| message.content.as_str())
                .collect::<Vec<_>>(),
            vec!["First", "Second"]
        );
        assert_eq!(
            get_thread_conn(&conn, &thread.id)
                .expect("load thread")
                .expect("thread exists")
                .active_leaf_message_id
                .as_deref(),
            Some("msg-2")
        );
    }

    #[test]
    fn transcript_load_repairs_projection_from_ledger() {
        let conn = fresh_conn();
        seed_project(&conn, "project-a");
        let thread = ensure_test_thread(&conn, "thread-repair", Some("project-a"));
        append_user(&conn, &thread, "msg-1", "First");
        append_user(&conn, &thread, "msg-2", "Second");

        conn.execute(
            "DELETE FROM thread_messages WHERE thread_id = ?1",
            [&thread.id],
        )
        .expect("corrupt message projection");
        assert_eq!(
            conn.query_row(
                "SELECT COUNT(*) FROM thread_messages WHERE thread_id = ?1",
                [&thread.id],
                |row| row.get::<_, i64>(0),
            )
            .expect("count messages"),
            0
        );

        let transcript =
            load_transcript_conn(&conn, &thread.id, None).expect("load repaired transcript");

        assert_eq!(
            transcript
                .iter()
                .map(|message| message.content.as_str())
                .collect::<Vec<_>>(),
            vec!["First", "Second"]
        );
        assert_eq!(
            conn.query_row(
                "SELECT COUNT(*) FROM thread_messages WHERE thread_id = ?1",
                [&thread.id],
                |row| row.get::<_, i64>(0),
            )
            .expect("count repaired messages"),
            2
        );
    }

    #[test]
    fn projection_repair_skips_replay_when_current_and_catches_raw_ledger_inserts() {
        let conn = fresh_conn();
        seed_project(&conn, "project-a");
        let thread = ensure_test_thread(&conn, "thread-fast-path", Some("project-a"));
        append_user(&conn, &thread, "msg-1", "First");

        // The append already repaired the projection, so a fresh repair
        // must take the fast path and skip the ledger replay entirely.
        let skipped =
            repair_thread_projection_conn(&conn, &thread.id).expect("repair current projection");
        assert!(
            skipped.is_none(),
            "expected fast path to skip replay for a current projection"
        );

        // An event written straight into the ledger (bypassing
        // append_event_conn) must still be picked up by the next repair.
        let next_sequence: i64 = conn
            .query_row(
                "SELECT MAX(sequence) + 1 FROM conversation_ledger_events WHERE thread_id = ?1",
                [&thread.id],
                |row| row.get(0),
            )
            .expect("next sequence");
        conn.execute(
            "INSERT INTO conversation_ledger_events
             (id, thread_id, sequence, event_type, actor, occurred_at, payload_json,
              payload_sha256, schema_version)
             VALUES (?1, ?2, ?3, 'thread.renamed', 'system', ?4, ?5, 'raw', 1)",
            rusqlite::params![
                "evt-raw-rename",
                thread.id,
                next_sequence,
                Utc::now().to_rfc3339(),
                json!({
                    "threadId": thread.id,
                    "nextTitle": "Renamed out of band",
                    "updatedAt": Utc::now(),
                })
                .to_string(),
            ],
        )
        .expect("raw ledger insert");

        assert!(repair_thread_projection_conn(&conn, &thread.id)
            .expect("raw insert requires a defensive rebuild")
            .is_some());
        let renamed = get_thread_conn(&conn, &thread.id)
            .expect("direct get repairs the stale projection")
            .expect("thread exists");
        assert_eq!(renamed.title, "Renamed out of band");

        // The direct read rebuilt and re-stamped the projection.
        assert!(repair_thread_projection_conn(&conn, &thread.id)
            .expect("repair restamped projection")
            .is_none());
    }

    #[test]
    fn thread_selection_reads_repaired_thread_mode_and_active_branch() {
        let conn = fresh_conn();
        seed_project(&conn, "project-a");
        let thread = ensure_test_thread(&conn, "thread-mode-repair", Some("project-a"));
        append_user(&conn, &thread, "msg-1", "Question");
        set_thread_mode_conn(
            &conn,
            SetThreadModeInput {
                thread_id: thread.id.clone(),
                mode: "grounded_research".to_string(),
            },
        )
        .expect("set mode");

        conn.execute(
            "UPDATE workroom_threads
             SET mode = 'work', active_leaf_message_id = NULL
             WHERE id = ?1",
            [&thread.id],
        )
        .expect("corrupt thread projection");

        let repaired = select_thread_conn(&conn, &thread.id, None).expect("select repaired thread");

        assert_eq!(repaired.thread.mode, "grounded_research");
        assert_eq!(repaired.messages.len(), 1);
        assert_eq!(repaired.messages[0].content, "Question");
    }

    #[test]
    fn run_event_load_repairs_projection_from_ledger_run_id() {
        let conn = fresh_conn();
        seed_project(&conn, "project-a");
        let thread = ensure_test_thread(&conn, "thread-run-repair", Some("project-a"));
        let user_message = append_user(&conn, &thread, "msg-run-repair", "Do the work");
        let run = start_test_run(&conn, &thread, &user_message, "run-repair");
        append_run_event_conn(
            &conn,
            AppendRunEventInput {
                id: Some("event-repair".to_string()),
                run_id: run.id.clone(),
                thread_id: thread.id.clone(),
                sequence: None,
                event_type: "thinking".to_string(),
                summary: "Prepared context".to_string(),
                detail: json!({ "phase": "context" }),
                group_id: None,
                parent_event_id: None,
                started_at: None,
                finished_at: None,
                status: None,
            },
        )
        .expect("append run event");

        conn.execute("DELETE FROM thread_runs WHERE id = ?1", [&run.id])
            .expect("corrupt run projection");
        assert_eq!(
            conn.query_row(
                "SELECT COUNT(*) FROM thread_runs WHERE id = ?1",
                [&run.id],
                |row| row.get::<_, i64>(0),
            )
            .expect("count runs"),
            0
        );
        assert_eq!(
            conn.query_row(
                "SELECT COUNT(*) FROM run_events WHERE run_id = ?1",
                [&run.id],
                |row| row.get::<_, i64>(0),
            )
            .expect("count run events"),
            0
        );

        let events = load_run_events_conn(&conn, &run.id).expect("load repaired run events");

        assert_eq!(events.len(), 1);
        assert_eq!(events[0].id, "event-repair");
        assert_eq!(events[0].summary, "Prepared context");
        assert_eq!(
            conn.query_row(
                "SELECT COUNT(*) FROM thread_runs WHERE id = ?1",
                [&run.id],
                |row| row.get::<_, i64>(0),
            )
            .expect("count repaired runs"),
            1
        );
    }

    #[test]
    fn active_branch_ignores_sibling_messages() {
        let conn = fresh_conn();
        seed_project(&conn, "project-a");
        let thread = ensure_test_thread(&conn, "thread-a", Some("project-a"));
        let root = append_user(&conn, &thread, "msg-root", "Root");

        let branch_a = append_message_conn(
            &conn,
            AppendMessageInput {
                id: Some("msg-a".to_string()),
                thread_id: thread.id.clone(),
                project_id: thread.project_id.clone(),
                parent_message_id: Some(root.id.clone()),
                use_active_leaf_parent: false,
                role: "assistant".to_string(),
                mode: "work".to_string(),
                content: "Branch A".to_string(),
                content_format: None,
                status: None,
                source: "agent".to_string(),
                created_at: None,
                run_id: None,
                retry_of_message_id: None,
                metadata: json!({}),
            },
        )
        .expect("append first branch");
        append_message_conn(
            &conn,
            AppendMessageInput {
                id: Some("msg-b".to_string()),
                thread_id: thread.id.clone(),
                project_id: thread.project_id.clone(),
                parent_message_id: Some(root.id.clone()),
                use_active_leaf_parent: false,
                role: "assistant".to_string(),
                mode: "work".to_string(),
                content: "Branch B".to_string(),
                content_format: None,
                status: None,
                source: "agent".to_string(),
                created_at: None,
                run_id: None,
                retry_of_message_id: None,
                metadata: json!({}),
            },
        )
        .expect("append second branch");

        let flat = load_transcript_conn(&conn, &thread.id, None).expect("load flat");
        assert_eq!(flat.len(), 3);

        let active = load_active_branch_conn(&conn, &thread.id, None).expect("load active");
        assert_eq!(
            active
                .iter()
                .map(|message| message.content.as_str())
                .collect::<Vec<_>>(),
            vec!["Root", "Branch B"]
        );

        let old_branch =
            load_message_branch_conn(&conn, &thread.id, &branch_a.id, None).expect("load branch a");
        assert_eq!(
            old_branch
                .iter()
                .map(|message| message.content.as_str())
                .collect::<Vec<_>>(),
            vec!["Root", "Branch A"]
        );
    }

    /// The shape `conversation_append_user_message` builds for an edited
    /// message: same parent as the message it replaces, `retry_of` pointing
    /// back at it. The replaced wording — and the stopped run beneath it —
    /// must leave the active branch, because that branch is what
    /// `build_context` feeds the next run.
    #[test]
    fn an_edited_user_message_replaces_its_original_on_the_active_branch() {
        let conn = fresh_conn();
        seed_project(&conn, "project-a");
        let thread = ensure_test_thread(&conn, "thread-a", Some("project-a"));
        let first = append_user(&conn, &thread, "msg-first", "Earlier question");
        let original = append_user(&conn, &thread, "msg-original", "Chart the wrong column");

        let edited = append_message_conn(
            &conn,
            AppendMessageInput {
                id: Some("msg-edited".to_string()),
                thread_id: thread.id.clone(),
                project_id: thread.project_id.clone(),
                parent_message_id: original.parent_message_id.clone(),
                use_active_leaf_parent: false,
                role: "user".to_string(),
                mode: "work".to_string(),
                content: "Chart column D".to_string(),
                content_format: None,
                status: None,
                source: "user".to_string(),
                created_at: None,
                run_id: None,
                retry_of_message_id: Some(original.id.clone()),
                metadata: json!({}),
            },
        )
        .expect("append edited message");

        assert_eq!(
            original.parent_message_id.as_deref(),
            Some(first.id.as_str())
        );
        assert_eq!(edited.parent_message_id.as_deref(), Some(first.id.as_str()));
        assert_eq!(
            edited.retry_of_message_id.as_deref(),
            Some(original.id.as_str())
        );

        let active = load_active_branch_conn(&conn, &thread.id, None).expect("load active");
        assert_eq!(
            active
                .iter()
                .map(|message| message.content.as_str())
                .collect::<Vec<_>>(),
            vec!["Earlier question", "Chart column D"],
            "the replaced wording must not reach the next run's context"
        );

        // History is preserved: the original is still in the ledger, and its
        // own branch still reads back intact.
        let flat = load_transcript_conn(&conn, &thread.id, None).expect("load flat");
        assert_eq!(flat.len(), 3);
        let replaced_branch = load_message_branch_conn(&conn, &thread.id, &original.id, None)
            .expect("load replaced branch");
        assert_eq!(
            replaced_branch
                .iter()
                .map(|message| message.content.as_str())
                .collect::<Vec<_>>(),
            vec!["Earlier question", "Chart the wrong column"]
        );
    }

    /// Two surfaces can hold one thread now, so the "one run at a time"
    /// rule lives in the store rather than in either composer.
    #[test]
    fn a_thread_refuses_a_second_run_while_one_is_in_flight() {
        let conn = fresh_conn();
        seed_project(&conn, "project-a");
        let thread = ensure_test_thread(&conn, "thread-a", Some("project-a"));
        let first_message = append_user(&conn, &thread, "msg-1", "From the Workroom");
        let first = start_test_run(&conn, &thread, &first_message, "run-1");
        assert_eq!(first.status, "running");

        let second_message = append_user(&conn, &thread, "msg-2", "From the Workbench dock");
        let refused = start_run_conn(
            &conn,
            StartRunInput {
                id: Some("run-2".to_string()),
                thread_id: thread.id.clone(),
                project_id: thread.project_id.clone(),
                user_message_id: second_message.id.clone(),
                mode: "workmate".to_string(),
                provider: None,
                model: None,
                retry_of_run_id: None,
                metadata: json!({}),
            },
        )
        .expect_err("a second run must not start while the first is live");
        let message = refused.to_string();
        assert!(message.starts_with(RUN_IN_FLIGHT_ERROR), "{message}");
        assert!(message.contains("run-1"), "{message}");

        finish_run_conn(
            &conn,
            FinishRunInput {
                run_id: first.id.clone(),
                status: "complete".to_string(),
                assistant_message_id: None,
                error_code: None,
                error_message: None,
                finished_at: None,
            },
        )
        .expect("finish first run");
        let second = start_test_run(&conn, &thread, &second_message, "run-2");
        assert_eq!(second.status, "running");
    }

    #[test]
    fn transcript_cursor_continues_active_branch_without_siblings() {
        let conn = fresh_conn();
        seed_project(&conn, "project-a");
        let thread = ensure_test_thread(&conn, "thread-a", Some("project-a"));

        let append_assistant = |id: &str, parent: &str, content: &str| -> ThreadMessage {
            append_message_conn(
                &conn,
                AppendMessageInput {
                    id: Some(id.to_string()),
                    thread_id: thread.id.clone(),
                    project_id: thread.project_id.clone(),
                    parent_message_id: Some(parent.to_string()),
                    use_active_leaf_parent: false,
                    role: "assistant".to_string(),
                    mode: "work".to_string(),
                    content: content.to_string(),
                    content_format: None,
                    status: None,
                    source: "agent".to_string(),
                    created_at: None,
                    run_id: None,
                    retry_of_message_id: None,
                    metadata: json!({}),
                },
            )
            .expect("append assistant")
        };

        let root = append_user(&conn, &thread, "msg-root", "Root");
        // Abandoned sibling first, so the active leaf ends on the main chain.
        append_assistant("msg-sibling", &root.id, "Sibling");
        let m1 = append_assistant("msg-1", &root.id, "M1");
        let m2 = append_assistant("msg-2", &m1.id, "M2");
        append_assistant("msg-3", &m2.id, "M3");

        // Page 1: newest two messages of the active branch.
        let page1 = load_active_branch_conn(&conn, &thread.id, Some(2)).expect("page 1");
        assert_eq!(
            page1.iter().map(|m| m.content.as_str()).collect::<Vec<_>>(),
            vec!["M2", "M3"]
        );

        // Page 2: continues above the page-1 cursor on the same chain; the
        // sibling shares created_at ordering but must not appear.
        let page2 = load_message_branch_before_conn(&conn, &thread.id, &page1[0].id, Some(2))
            .expect("page 2");
        assert_eq!(
            page2.iter().map(|m| m.content.as_str()).collect::<Vec<_>>(),
            vec!["Root", "M1"]
        );

        // Paging above the root returns nothing (history exhausted).
        let page3 = load_message_branch_before_conn(&conn, &thread.id, &page2[0].id, Some(2))
            .expect("page 3");
        assert!(page3.is_empty());

        // An unknown cursor is an error, not an empty page.
        assert!(
            load_message_branch_before_conn(&conn, &thread.id, "msg-missing", Some(2)).is_err()
        );
    }

    #[test]
    fn active_branch_can_be_restored_to_a_retry_source() {
        let conn = fresh_conn();
        seed_project(&conn, "project-a");
        let thread = ensure_test_thread(&conn, "thread-a", Some("project-a"));
        let first = append_user(&conn, &thread, "msg-first", "Original task");
        let first_answer = append_message_conn(
            &conn,
            AppendMessageInput {
                id: Some("msg-first-answer".to_string()),
                thread_id: thread.id.clone(),
                project_id: thread.project_id.clone(),
                parent_message_id: Some(first.id.clone()),
                use_active_leaf_parent: false,
                role: "assistant".to_string(),
                mode: "work".to_string(),
                content: "Failed answer".to_string(),
                content_format: None,
                status: Some("failed".to_string()),
                source: "agent".to_string(),
                created_at: None,
                run_id: None,
                retry_of_message_id: None,
                metadata: json!({}),
            },
        )
        .expect("append first answer");
        let unrelated = append_user(&conn, &thread, "msg-unrelated", "Different follow-up");

        let active = load_active_branch_conn(&conn, &thread.id, None).expect("load active branch");
        assert_eq!(
            active
                .iter()
                .map(|message| message.content.as_str())
                .collect::<Vec<_>>(),
            vec!["Original task", "Failed answer", "Different follow-up"]
        );

        set_active_leaf_message_conn(&conn, &thread.id, &first.id)
            .expect("restore active retry branch");
        let restored =
            load_active_branch_conn(&conn, &thread.id, None).expect("load restored branch");
        assert_eq!(
            restored
                .iter()
                .map(|message| message.content.as_str())
                .collect::<Vec<_>>(),
            vec!["Original task"]
        );
        assert_eq!(
            first_answer.parent_message_id.as_deref(),
            Some(first.id.as_str())
        );
        assert_eq!(
            unrelated.parent_message_id.as_deref(),
            Some(first_answer.id.as_str())
        );
        assert_eq!(
            ledger_event_count(&conn, &thread.id, "branch.active_changed"),
            1
        );

        projection::rebuild_thread_projection_conn(&conn, &thread.id)
            .expect("rebuild branch active projection");
        let rebuilt =
            load_active_branch_conn(&conn, &thread.id, None).expect("load rebuilt active branch");
        assert_eq!(
            rebuilt
                .iter()
                .map(|message| message.content.as_str())
                .collect::<Vec<_>>(),
            vec!["Original task"]
        );
    }

    #[test]
    fn batch_listing_repairs_missing_threads_and_preserves_scope_results() {
        let conn = fresh_conn();
        for project in ["a", "b"] {
            seed_project(&conn, project);
        }
        ensure_test_thread(&conn, "pinned", Some("a"));
        set_thread_pinned_conn(&conn, "pinned", true).unwrap();
        ensure_test_thread(&conn, "recovered", Some("a"));
        ensure_test_thread(&conn, "archived", Some("a"));
        archive_thread_conn(&conn, "archived").unwrap();
        ensure_test_thread(&conn, "broken", Some("b"));
        ensure_test_thread(&conn, "unfiled", None);
        // Simulate an interrupted projection with its authoritative ledger intact.
        conn.execute_batch(
            "PRAGMA foreign_keys = OFF;
             DELETE FROM workroom_threads WHERE id = 'recovered';
             PRAGMA foreign_keys = ON;
             UPDATE workroom_threads SET created_at = 'broken' WHERE id = 'broken';",
        )
        .unwrap();
        let scopes = [
            Some("a".into()),
            Some("b".into()),
            None,
            Some("empty".into()),
        ];
        let listings = list_threads_for_projects_conn(&conn, &scopes).expect("list projects");
        let ids = |listing: &ProjectThreadListing| {
            listing.threads.as_ref().map(|threads| {
                threads
                    .iter()
                    .map(|thread| thread.id.clone())
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(
            listings
                .iter()
                .map(|scope| scope.project_id.clone())
                .collect::<Vec<_>>(),
            scopes
        );
        assert_eq!(ids(&listings[0]).unwrap(), ["pinned", "recovered"]);
        assert!(listings[1].threads.is_none());
        assert_eq!(ids(&listings[2]).unwrap(), ["unfiled"]);
        assert!(listings[3].threads.as_ref().unwrap().is_empty());
        assert!(conn.is_autocommit());
    }

    #[test]
    fn project_and_thread_isolation_are_storage_enforced() {
        let conn = fresh_conn();
        seed_project(&conn, "project-a");
        seed_project(&conn, "project-b");
        let thread_a = ensure_test_thread(&conn, "thread-a", Some("project-a"));
        let thread_b = ensure_test_thread(&conn, "thread-b", Some("project-b"));
        append_user(&conn, &thread_a, "msg-a", "A only");
        append_user(&conn, &thread_b, "msg-b", "B only");

        let project_a_threads =
            list_threads_conn(&conn, Some("project-a"), None).expect("list project a");
        assert_eq!(project_a_threads.len(), 1);
        assert_eq!(project_a_threads[0].id, "thread-a");

        let transcript_a = load_transcript_conn(&conn, &thread_a.id, None).expect("load a");
        assert_eq!(transcript_a.len(), 1);
        assert_eq!(transcript_a[0].content, "A only");

        let mismatch = append_message_conn(
            &conn,
            AppendMessageInput {
                id: Some("bad-msg".to_string()),
                thread_id: thread_a.id.clone(),
                project_id: Some("project-b".to_string()),
                parent_message_id: None,
                use_active_leaf_parent: true,
                role: "user".to_string(),
                mode: "work".to_string(),
                content: "wrong project".to_string(),
                content_format: None,
                status: None,
                source: "user".to_string(),
                created_at: None,
                run_id: None,
                retry_of_message_id: None,
                metadata: json!({}),
            },
        );
        assert!(mismatch.is_err());
    }

    #[test]
    fn null_project_threads_are_filtered_by_mode() {
        let conn = fresh_conn();
        ensure_thread_conn(
            &conn,
            EnsureThreadInput {
                id: "chat-thread".to_string(),
                project_id: None,
                title: Some("Chat thread".to_string()),
                mode: Some("chat".to_string()),
            },
        )
        .expect("create chat thread");
        ensure_thread_conn(
            &conn,
            EnsureThreadInput {
                id: "scratch-thread".to_string(),
                project_id: None,
                title: Some("Scratch thread".to_string()),
                mode: Some("work".to_string()),
            },
        )
        .expect("create scratch thread");

        let chats = list_threads_conn(&conn, None, Some("chat")).expect("list chats");
        assert_eq!(chats.len(), 1);
        assert_eq!(chats[0].id, "chat-thread");
        assert_eq!(chats[0].mode, "chat");
    }

    #[test]
    fn chat_history_listing_does_not_rebuild_unrelated_existing_threads() {
        let conn = fresh_conn();
        ensure_thread_conn(
            &conn,
            EnsureThreadInput {
                id: "chat-thread".to_string(),
                project_id: None,
                title: Some("Chat thread".to_string()),
                mode: Some("chat".to_string()),
            },
        )
        .expect("create chat thread");
        ensure_thread_conn(
            &conn,
            EnsureThreadInput {
                id: "legacy-scratch".to_string(),
                project_id: None,
                title: Some("Legacy scratch".to_string()),
                mode: Some("work".to_string()),
            },
        )
        .expect("create scratch thread");
        conn.execute(
            "UPDATE conversation_ledger_events
             SET payload_json = 'not-json'
             WHERE thread_id = 'legacy-scratch' AND event_type = 'thread.created'",
            [],
        )
        .expect("corrupt unrelated legacy event");

        let chats = list_threads_conn(&conn, None, Some("chat")).expect("list chats");

        assert_eq!(chats.len(), 1);
        assert_eq!(chats[0].id, "chat-thread");
    }

    #[test]
    fn chat_thread_survives_a_database_reopen() {
        let directory = tempfile::tempdir().expect("temp directory");
        let path = directory.path().join("chat-history.db");
        {
            let conn = rusqlite::Connection::open(&path).expect("open database");
            crate::storage::db::run_migrations(&conn).expect("migrations apply");
            create_thread_conn(
                &conn,
                CreateThreadInput {
                    project_id: None,
                    title: Some("Durable chat".to_string()),
                    mode: Some("chat".to_string()),
                },
            )
            .expect("create chat");
            assert!(conn.is_autocommit());
        }

        let reopened = rusqlite::Connection::open(&path).expect("reopen database");
        crate::storage::db::run_migrations(&reopened).expect("migrations remain valid");
        let chats = list_threads_conn(&reopened, None, Some("chat")).expect("list reopened chats");
        assert_eq!(chats.len(), 1);
        assert_eq!(chats[0].title, "Durable chat");
        assert_eq!(chats[0].mode, "chat");
    }

    #[test]
    fn run_lifecycle_retry_linkage_and_event_sequence_are_durable() {
        let conn = fresh_conn();
        seed_project(&conn, "project-a");
        let thread = ensure_test_thread(&conn, "thread-a", Some("project-a"));
        let user_message = append_user(&conn, &thread, "msg-user", "Do the work");
        let first_run = start_run_conn(
            &conn,
            StartRunInput {
                id: Some("run-1".to_string()),
                thread_id: thread.id.clone(),
                project_id: thread.project_id.clone(),
                user_message_id: user_message.id.clone(),
                mode: "work".to_string(),
                provider: Some("openai".to_string()),
                model: Some("gpt-test".to_string()),
                retry_of_run_id: None,
                metadata: json!({}),
            },
        )
        .expect("start first run");
        finish_run_conn(
            &conn,
            FinishRunInput {
                run_id: first_run.id.clone(),
                status: "failed".to_string(),
                assistant_message_id: None,
                error_code: Some("provider_error".to_string()),
                error_message: Some("empty response".to_string()),
                finished_at: None,
            },
        )
        .expect("finish failed run");
        let retry = start_run_conn(
            &conn,
            StartRunInput {
                id: Some("run-2".to_string()),
                thread_id: thread.id.clone(),
                project_id: thread.project_id.clone(),
                user_message_id: user_message.id.clone(),
                mode: "work".to_string(),
                provider: Some("openai".to_string()),
                model: Some("gpt-test".to_string()),
                retry_of_run_id: Some(first_run.id.clone()),
                metadata: json!({}),
            },
        )
        .expect("start retry");
        assert_eq!(retry.retry_of_run_id.as_deref(), Some("run-1"));
        assert_eq!(retry.user_message_id, "msg-user");
        assert_eq!(ledger_event_count(&conn, &thread.id, "retry.requested"), 1);
        assert_eq!(ledger_event_count(&conn, &thread.id, "retry.started"), 1);

        append_run_event_conn(
            &conn,
            AppendRunEventInput {
                id: Some("event-1".to_string()),
                run_id: retry.id.clone(),
                thread_id: thread.id.clone(),
                sequence: None,
                event_type: "thinking".to_string(),
                summary: "Prepared context".to_string(),
                detail: json!({ "safe": true }),
                group_id: None,
                parent_event_id: None,
                started_at: None,
                finished_at: None,
                status: None,
            },
        )
        .expect("append event one");
        append_run_event_conn(
            &conn,
            AppendRunEventInput {
                id: Some("event-2".to_string()),
                run_id: retry.id.clone(),
                thread_id: thread.id.clone(),
                sequence: None,
                event_type: "tool_call".to_string(),
                summary: "Read source file".to_string(),
                detail: json!({ "path": "src/main.tsx" }),
                group_id: Some("files".to_string()),
                parent_event_id: None,
                started_at: None,
                finished_at: None,
                status: None,
            },
        )
        .expect("append event two");

        let events = load_run_events_conn(&conn, &retry.id).expect("load events");
        assert_eq!(
            events
                .iter()
                .map(|event| event.sequence)
                .collect::<Vec<_>>(),
            vec![1, 2]
        );
    }

    #[test]
    fn context_snapshots_and_citations_are_linked_to_runs() {
        let conn = fresh_conn();
        seed_project(&conn, "project-a");
        let thread = ensure_test_thread(&conn, "thread-a", Some("project-a"));
        let user_message = append_user(&conn, &thread, "msg-user", "Research this");
        let run = start_run_conn(
            &conn,
            StartRunInput {
                id: Some("run-1".to_string()),
                thread_id: thread.id.clone(),
                project_id: thread.project_id.clone(),
                user_message_id: user_message.id.clone(),
                mode: "grounded_research".to_string(),
                provider: Some("openai".to_string()),
                model: Some("gpt-test".to_string()),
                retry_of_run_id: None,
                metadata: json!({}),
            },
        )
        .expect("start run");
        let snapshot = record_context_snapshot_conn(
            &conn,
            RecordContextSnapshotInput {
                id: Some("ctx-1".to_string()),
                thread_id: thread.id.clone(),
                run_id: run.id.clone(),
                strategy: "recent_messages".to_string(),
                token_budget: Some(4096),
                messages: json!([{ "role": "user", "content": "Research this" }]),
                sources: json!([]),
                omitted: json!([]),
                summary: Some("One user message".to_string()),
            },
        )
        .expect("snapshot");
        assert_eq!(snapshot.id, "ctx-1");
        assert_eq!(
            get_run_conn(&conn, &run.id)
                .expect("load run")
                .expect("run exists")
                .context_snapshot_id
                .as_deref(),
            Some("ctx-1")
        );
        assert_eq!(
            ledger_event_count(&conn, &thread.id, "run.context_built"),
            1
        );
        assert_eq!(
            ledger_event_count(&conn, &thread.id, "context.snapshot_recorded"),
            1
        );

        let assistant = append_message_conn(
            &conn,
            AppendMessageInput {
                id: Some("msg-assistant".to_string()),
                thread_id: thread.id.clone(),
                project_id: thread.project_id.clone(),
                parent_message_id: None,
                use_active_leaf_parent: true,
                role: "assistant".to_string(),
                mode: "grounded_research".to_string(),
                content: "Answer".to_string(),
                content_format: None,
                status: None,
                source: "agent".to_string(),
                created_at: None,
                run_id: Some(run.id.clone()),
                retry_of_message_id: None,
                metadata: json!({}),
            },
        )
        .expect("assistant message");
        let source = add_source_ref_conn(
            &conn,
            AddSourceRefInput {
                id: Some("src-1".to_string()),
                project_id: thread.project_id.clone(),
                thread_id: Some(thread.id.clone()),
                source_type: "web".to_string(),
                title: "Source".to_string(),
                uri: "https://example.com".to_string(),
                trusted_state: "trusted".to_string(),
                metadata: json!({}),
            },
        )
        .expect("source");
        let project_sources =
            list_source_refs_conn(&conn, Some("project-a"), None).expect("list project sources");
        assert_eq!(project_sources.len(), 1);
        assert_eq!(project_sources[0].id, source.id);

        let output = create_thread_output_conn(
            &conn,
            CreateThreadOutputInput {
                id: Some("out-1".to_string()),
                thread_id: thread.id.clone(),
                run_id: Some(run.id.clone()),
                kind: "grounded_answer".to_string(),
                title: "Grounded answer".to_string(),
                status: Some("ready".to_string()),
                path: None,
                content: json!({ "citationCount": 2 }),
            },
        )
        .expect("output");
        assert_eq!(output.kind, "grounded_answer");
        assert_eq!(
            list_thread_outputs_conn(&conn, &thread.id)
                .expect("list outputs")
                .len(),
            1
        );

        let first = add_citation_conn(
            &conn,
            AddCitationInput {
                id: Some("cite-1".to_string()),
                run_id: run.id.clone(),
                assistant_message_id: assistant.id.clone(),
                source_ref_id: source.id.clone(),
                quote: "Evidence".to_string(),
                location_label: Some("p. 1".to_string()),
                source_offset_start: Some(0),
                source_offset_end: Some(8),
                metadata: json!({}),
            },
        )
        .expect("first citation");
        let second = add_citation_conn(
            &conn,
            AddCitationInput {
                id: Some("cite-2".to_string()),
                run_id: run.id.clone(),
                assistant_message_id: assistant.id.clone(),
                source_ref_id: source.id.clone(),
                quote: "More evidence".to_string(),
                location_label: Some("p. 2".to_string()),
                source_offset_start: Some(9),
                source_offset_end: Some(22),
                metadata: json!({ "originalCitationId": "kc_source_2" }),
            },
        )
        .expect("second citation");

        assert_eq!(first.display_number, 1);
        assert_eq!(second.display_number, 2);
        assert_eq!(
            list_citations_for_message_conn(&conn, &assistant.id)
                .expect("list message citations")
                .len(),
            2
        );
        assert_eq!(
            find_citation_for_inspection_conn(&conn, "kc_source_2")
                .expect("inspect by knowledge id")
                .expect("citation found")
                .id,
            second.id
        );
    }

    #[test]
    fn projection_rebuild_preserves_grounded_answer_metadata_and_citations() {
        let conn = fresh_conn();
        seed_project(&conn, "project-a");
        let thread = ensure_test_thread(&conn, "thread-grounded-rebuild", Some("project-a"));
        let user_message = append_user(&conn, &thread, "msg-grounded-user", "Research this");
        let run = start_run_conn(
            &conn,
            StartRunInput {
                id: Some("run-grounded".to_string()),
                thread_id: thread.id.clone(),
                project_id: thread.project_id.clone(),
                user_message_id: user_message.id.clone(),
                mode: "grounded_research".to_string(),
                provider: Some("openai".to_string()),
                model: Some("gpt-test".to_string()),
                retry_of_run_id: None,
                metadata: json!({ "kind": "knowledge_analysis" }),
            },
        )
        .expect("start grounded run");
        let analysis = json!({
            "query": "Research this",
            "mode": "ask",
            "answer": "The cited answer is stable. [kc_source_1]",
            "citations": [{
                "id": "kc_source_1",
                "sourceId": "source_1",
                "sourceTitle": "Source",
                "location": "chunk 1",
                "excerpt": "The cited answer is stable.",
                "supportStrength": "strong"
            }],
            "claims": [],
            "contradictions": [],
            "unsupported": false
        });
        let assistant = append_message_conn(
            &conn,
            AppendMessageInput {
                id: Some("msg-grounded-assistant".to_string()),
                thread_id: thread.id.clone(),
                project_id: thread.project_id.clone(),
                parent_message_id: None,
                use_active_leaf_parent: true,
                role: "assistant".to_string(),
                mode: "grounded_research".to_string(),
                content: "The cited answer is stable. [kc_source_1]".to_string(),
                content_format: None,
                status: None,
                source: "agent".to_string(),
                created_at: None,
                run_id: Some(run.id.clone()),
                retry_of_message_id: None,
                metadata: json!({
                    "outputKind": "grounded_answer",
                    "analysis": analysis,
                }),
            },
        )
        .expect("assistant message");
        finish_run_conn(
            &conn,
            FinishRunInput {
                run_id: run.id.clone(),
                status: "complete".to_string(),
                assistant_message_id: Some(assistant.id.clone()),
                error_code: None,
                error_message: None,
                finished_at: None,
            },
        )
        .expect("finish run");
        let source = add_source_ref_conn(
            &conn,
            AddSourceRefInput {
                id: Some("src-grounded".to_string()),
                project_id: thread.project_id.clone(),
                thread_id: Some(thread.id.clone()),
                source_type: "knowledge".to_string(),
                title: "Source".to_string(),
                uri: "knowledge-source:source_1".to_string(),
                trusted_state: "trusted".to_string(),
                metadata: json!({ "sourceId": "source_1" }),
            },
        )
        .expect("source");
        let citation = add_citation_conn(
            &conn,
            AddCitationInput {
                id: Some("cite-grounded".to_string()),
                run_id: run.id.clone(),
                assistant_message_id: assistant.id.clone(),
                source_ref_id: source.id.clone(),
                quote: "The cited answer is stable.".to_string(),
                location_label: Some("chunk 1".to_string()),
                source_offset_start: None,
                source_offset_end: None,
                metadata: json!({ "originalCitationId": "kc_source_1" }),
            },
        )
        .expect("citation");

        let report = projection::rebuild_thread_projection_conn(&conn, &thread.id)
            .expect("rebuild projection");
        assert!(report.event_count >= 1);
        assert_eq!(report.citation_count, 1);
        assert_eq!(
            get_message_conn(&conn, &assistant.id)
                .expect("load assistant")
                .expect("assistant")
                .metadata
                .get("outputKind")
                .and_then(Value::as_str),
            Some("grounded_answer")
        );
        assert_eq!(
            find_citation_for_inspection_conn(&conn, "kc_source_1")
                .expect("inspect citation")
                .expect("citation found")
                .id,
            citation.id
        );
    }

    #[test]
    fn thread_lifecycle_metadata_is_durable() {
        let conn = fresh_conn();
        seed_project(&conn, "project-a");
        let thread_a = ensure_test_thread(&conn, "thread-a", Some("project-a"));
        let thread_b = ensure_test_thread(&conn, "thread-b", Some("project-a"));

        let renamed =
            rename_thread_conn(&conn, &thread_a.id, "Renamed thread").expect("rename thread");
        assert_eq!(renamed.title, "Renamed thread");
        assert!(
            set_thread_pinned_conn(&conn, &thread_a.id, true)
                .expect("pin thread")
                .pinned
        );
        set_thread_sort_order_conn(&conn, &thread_a.id, 2.0).expect("sort a");
        set_thread_sort_order_conn(&conn, &thread_b.id, 1.0).expect("sort b");

        let listed = list_threads_conn(&conn, Some("project-a"), None).expect("list threads");
        assert_eq!(listed[0].id, thread_a.id);
        assert!(listed[0].pinned);

        let archived = archive_thread_conn(&conn, &thread_a.id).expect("archive thread");
        assert!(archived.archived_at.is_some());
        let listed_after_archive =
            list_threads_conn(&conn, Some("project-a"), None).expect("list after archive");
        assert_eq!(
            listed_after_archive
                .iter()
                .map(|thread| thread.id.as_str())
                .collect::<Vec<_>>(),
            vec![thread_b.id.as_str()]
        );
    }

    #[test]
    fn deleting_a_thread_from_a_project_archives_it_and_legacy_sessions_can_be_purged() {
        use crate::storage::sessions::{remove_session_conn, ThreadRemoval};
        let conn = fresh_conn();
        seed_project(&conn, "project");
        ensure_test_thread(&conn, "archived", Some("project"));
        for id in ["archived", "legacy"] {
            conn.execute("INSERT INTO sessions(id,name,session_type,provider_type,provider_model,status,created_at,last_activity_at)
                VALUES (?1,'test','chat','test','test','idle','','')", [id]).unwrap();
            conn.execute(
                "INSERT INTO file_changes(session_id,file_path,change_type,recorded_at)
                VALUES (?1,'file','added',0)",
                [id],
            )
            .unwrap();
        }
        remove_session_conn(&conn, "archived", Some(ThreadRemoval::Archive), None).unwrap();
        remove_session_conn(&conn, "legacy", Some(ThreadRemoval::Purge), None).unwrap();
        assert!(get_thread_conn(&conn, "archived")
            .unwrap()
            .unwrap()
            .archived_at
            .is_some());
        assert!(get_thread_conn(&conn, "legacy").unwrap().is_none());
        let remaining: i64 = conn
            .query_row(
                "SELECT (SELECT COUNT(*) FROM sessions) + (SELECT COUNT(*) FROM file_changes)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(remaining, 0);
    }

    #[test]
    fn deleting_a_thread_removes_its_complete_conversation_graph() {
        let conn = fresh_conn();
        conn.execute_batch("PRAGMA foreign_keys = ON")
            .expect("enable cascades");
        let thread = ensure_thread_conn(
            &conn,
            EnsureThreadInput {
                id: "chat-delete".to_string(),
                project_id: None,
                title: Some("Delete me".to_string()),
                mode: Some("chat".to_string()),
            },
        )
        .expect("create chat");
        let user = append_user(&conn, &thread, "delete-user", "Question");
        let run = start_run_conn(
            &conn,
            StartRunInput {
                id: Some("delete-run".to_string()),
                thread_id: thread.id.clone(),
                project_id: None,
                user_message_id: user.id.clone(),
                mode: "chat".to_string(),
                provider: Some("openai".to_string()),
                model: Some("model".to_string()),
                retry_of_run_id: None,
                metadata: json!({}),
            },
        )
        .expect("start run");
        let assistant = append_message_conn(
            &conn,
            AppendMessageInput {
                id: Some("delete-assistant".to_string()),
                thread_id: thread.id.clone(),
                project_id: None,
                parent_message_id: None,
                use_active_leaf_parent: true,
                role: "assistant".to_string(),
                mode: "chat".to_string(),
                content: "Answer [1].".to_string(),
                content_format: None,
                status: None,
                source: "agent".to_string(),
                created_at: None,
                run_id: Some(run.id.clone()),
                retry_of_message_id: None,
                metadata: json!({}),
            },
        )
        .expect("append assistant");
        let source = add_source_ref_conn(
            &conn,
            AddSourceRefInput {
                id: Some("delete-source".to_string()),
                project_id: None,
                thread_id: Some(thread.id.clone()),
                source_type: "web".to_string(),
                title: "Captured source".to_string(),
                uri: "https://example.com".to_string(),
                trusted_state: "captured".to_string(),
                metadata: json!({ "passageText": "Evidence" }),
            },
        )
        .expect("add source");
        add_citation_conn(
            &conn,
            AddCitationInput {
                id: Some("delete-citation".to_string()),
                run_id: run.id.clone(),
                assistant_message_id: assistant.id,
                source_ref_id: source.id,
                quote: "Evidence".to_string(),
                location_label: None,
                source_offset_start: Some(0),
                source_offset_end: Some(8),
                metadata: json!({}),
            },
        )
        .expect("add citation");
        create_thread_output_conn(
            &conn,
            CreateThreadOutputInput {
                id: Some("delete-output".to_string()),
                thread_id: thread.id.clone(),
                run_id: Some(run.id),
                kind: "answer".to_string(),
                title: "Answer".to_string(),
                status: None,
                path: None,
                content: json!({}),
            },
        )
        .expect("add output");

        let deleted = delete_thread_conn(&conn, &thread.id, None).expect("delete thread");

        assert_eq!(deleted.id, thread.id);
        for table in [
            "workroom_threads",
            "thread_messages",
            "thread_runs",
            "thread_outputs",
            "source_refs",
            "citations",
            "conversation_ledger_events",
            "thread_branches",
        ] {
            let count = conn
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get::<_, i64>(0)
                })
                .expect("count conversation rows");
            assert_eq!(count, 0, "{table} retained deleted Chat data");
        }
    }

    #[test]
    fn fork_thread_copies_messages_and_parent_links() {
        let conn = fresh_conn();
        seed_project(&conn, "project-a");
        let thread = ensure_test_thread(&conn, "thread-a", Some("project-a"));
        let first = append_user(&conn, &thread, "msg-1", "First");
        let second = append_user(&conn, &thread, "msg-2", "Second");
        append_user(&conn, &thread, "msg-3", "Third");

        let forked = fork_thread_conn(
            &conn,
            ForkThreadInput {
                thread_id: thread.id.clone(),
                target_thread_id: None,
                from_message_id: Some(second.id.clone()),
                from_message_sequence: None,
                title: Some("Forked thread".to_string()),
            },
        )
        .expect("fork thread");
        assert_eq!(forked.title, "Forked thread");
        assert_eq!(forked.project_id, thread.project_id);

        let copied = load_transcript_conn(&conn, &forked.id, None).expect("load fork");
        assert_eq!(
            copied
                .iter()
                .map(|message| message.content.as_str())
                .collect::<Vec<_>>(),
            vec!["First", "Second"]
        );
        assert!(copied[0].parent_message_id.is_none());
        assert_eq!(
            copied[1].parent_message_id.as_deref(),
            Some(copied[0].id.as_str())
        );
        assert_eq!(
            copied[0]
                .metadata
                .get("forkedFromMessageId")
                .and_then(Value::as_str),
            Some(first.id.as_str())
        );
    }

    #[test]
    fn fork_thread_can_target_existing_empty_thread_by_sequence() {
        let conn = fresh_conn();
        seed_project(&conn, "project-a");
        let thread = ensure_test_thread(&conn, "thread-a", Some("project-a"));
        append_user(&conn, &thread, "msg-1", "First");
        append_user(&conn, &thread, "msg-2", "Second");
        append_user(&conn, &thread, "msg-3", "Third");

        let forked = fork_thread_conn(
            &conn,
            ForkThreadInput {
                thread_id: thread.id.clone(),
                target_thread_id: Some("target-thread".to_string()),
                from_message_id: None,
                from_message_sequence: Some(2),
                title: Some("Target thread".to_string()),
            },
        )
        .expect("fork thread");
        assert_eq!(forked.id, "target-thread");
        assert_eq!(forked.title, "Target thread");

        let copied = load_transcript_conn(&conn, &forked.id, None).expect("load fork");
        assert_eq!(
            copied
                .iter()
                .map(|message| message.content.as_str())
                .collect::<Vec<_>>(),
            vec!["First", "Second"]
        );
    }

    /// A fork is one transaction: when its last message copy fails, the new
    /// thread and the copies before it go too (PRIV-04/thread-fork).
    #[test]
    fn a_failed_message_copy_leaves_no_fork() {
        let conn = fresh_conn();
        seed_project(&conn, "project-a");
        let thread = ensure_test_thread(&conn, "thread-a", Some("project-a"));
        append_user(&conn, &thread, "msg-1", "First");
        append_user(&conn, &thread, "msg-2", "Second");
        append_user(&conn, &thread, "msg-3", "Third");
        conn.execute_batch(
            "CREATE TEMP TRIGGER reject_last_copy BEFORE INSERT ON thread_messages
             WHEN NEW.thread_id = 'target-thread' AND NEW.content = 'Third'
             BEGIN SELECT RAISE(ABORT, 'injected copy failure'); END;",
        )
        .unwrap();

        let result = fork_thread_conn(
            &conn,
            ForkThreadInput {
                thread_id: thread.id.clone(),
                target_thread_id: Some("target-thread".to_string()),
                from_message_id: None,
                from_message_sequence: None,
                title: Some("Target thread".to_string()),
            },
        );
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("injected copy failure"));
        assert!(conn.is_autocommit(), "the fork left a transaction open");
        assert!(get_thread_conn(&conn, "target-thread").unwrap().is_none());
        assert!(
            ledger::list_thread_ledger_events_conn(&conn, "target-thread")
                .unwrap()
                .is_empty()
        );
        assert_eq!(message_count_conn(&conn, &thread.id).unwrap(), 3);
    }

    #[test]
    fn compaction_is_stored_as_thread_message() {
        let conn = fresh_conn();
        seed_project(&conn, "project-a");
        let thread = ensure_test_thread(&conn, "thread-a", Some("project-a"));
        append_user(&conn, &thread, "msg-1", "First detailed request");
        let second = append_user(&conn, &thread, "msg-2", "Second detailed request");

        let compaction = compact_thread_conn(
            &conn,
            CompactThreadInput {
                thread_id: thread.id.clone(),
                through_message_id: second.id.clone(),
                summary: None,
            },
        )
        .expect("compact thread");

        assert_eq!(compaction.role, "system");
        assert_eq!(compaction.source, "compaction");
        assert!(compaction.content.contains("First detailed request"));
        assert_eq!(
            compaction
                .metadata
                .get("throughMessageId")
                .and_then(Value::as_str),
            Some(second.id.as_str())
        );
        assert_eq!(
            get_thread_conn(&conn, &thread.id)
                .expect("load thread")
                .expect("thread exists")
                .active_leaf_message_id
                .as_deref(),
            Some(compaction.id.as_str())
        );
        assert_eq!(
            ledger_event_count(&conn, &thread.id, "compaction.requested"),
            1
        );
        assert_eq!(
            ledger_event_count(&conn, &thread.id, "compaction.created"),
            1
        );
    }

    #[test]
    fn tool_call_records_are_linked_to_run_events() {
        let conn = fresh_conn();
        seed_project(&conn, "project-a");
        let thread = ensure_test_thread(&conn, "thread-a", Some("project-a"));
        let user_message = append_user(&conn, &thread, "msg-user", "Read file");
        let run = start_test_run(&conn, &thread, &user_message, "run-1");
        let event = append_run_event_conn(
            &conn,
            AppendRunEventInput {
                id: Some("event-1".to_string()),
                run_id: run.id.clone(),
                thread_id: thread.id.clone(),
                sequence: None,
                event_type: "file_read".to_string(),
                summary: "Read source".to_string(),
                detail: json!({ "path": "src/main.tsx" }),
                group_id: None,
                parent_event_id: None,
                started_at: None,
                finished_at: None,
                status: Some("complete".to_string()),
            },
        )
        .expect("append event");

        let tool_call = record_tool_call_conn(
            &conn,
            RecordToolCallInput {
                id: Some("tool-1".to_string()),
                run_id: run.id.clone(),
                event_id: event.id.clone(),
                tool_name: "file_read".to_string(),
                status: "complete".to_string(),
                input_summary: Some("src/main.tsx".to_string()),
                input_json: Some(json!({ "path": "src/main.tsx" })),
                output_summary: Some("ok".to_string()),
                output_json: Some(json!({ "preview": "ok" })),
                started_at: None,
                finished_at: None,
            },
        )
        .expect("record tool call");

        assert_eq!(tool_call.event_id, event.id);
        assert_eq!(tool_call.input_json["path"], "src/main.tsx");
        let calls = list_tool_calls_conn(&conn, &run.id).expect("list tool calls");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "tool-1");
    }

    #[test]
    fn prepared_tool_call_records_first_class_ledger_event() {
        let conn = fresh_conn();
        let thread = ensure_test_thread(&conn, "thread-tool-prepared", None);
        let user_message = append_user(&conn, &thread, "msg-tool-prepared", "Read file");
        let run = start_test_run(&conn, &thread, &user_message, "run-tool-prepared");
        let event = append_run_event_conn(
            &conn,
            AppendRunEventInput {
                id: Some("event-tool-prepared".to_string()),
                run_id: run.id.clone(),
                thread_id: thread.id.clone(),
                sequence: None,
                event_type: "file_read".to_string(),
                summary: "Prepared file_read".to_string(),
                detail: json!({ "phase": "prepared", "toolName": "file_read" }),
                group_id: Some("run-tool-prepared:tool:file_read".to_string()),
                parent_event_id: None,
                started_at: None,
                finished_at: None,
                status: Some("running".to_string()),
            },
        )
        .expect("append prepared event");

        record_tool_call_conn(
            &conn,
            RecordToolCallInput {
                id: Some("tool-prepared".to_string()),
                run_id: run.id.clone(),
                event_id: event.id,
                tool_name: "file_read".to_string(),
                status: "running".to_string(),
                input_summary: Some("src/main.tsx".to_string()),
                input_json: Some(json!({ "path": "src/main.tsx" })),
                output_summary: None,
                output_json: None,
                started_at: None,
                finished_at: None,
            },
        )
        .expect("record prepared tool call");

        assert_eq!(
            ledger_event_count(&conn, &thread.id, "tool_call.prepared"),
            1
        );
    }

    #[test]
    fn tool_result_outcomes_replay_with_legacy_outputs_unchanged() {
        let conn = fresh_conn();
        let thread = ensure_test_thread(&conn, "thread-tool-outcomes", None);
        let user = append_user(&conn, &thread, "msg-tool-outcomes", "Inspect the sheet");
        let run = start_test_run(&conn, &thread, &user, "run-tool-outcomes");
        for (id, status, output) in [
            ("legacy", "complete", json!({"preview":"legacy content"})),
            (
                "rejected",
                "failed",
                json!({"preview":"Invalid input", "isError":true, "executed":false}),
            ),
            (
                "successful",
                "complete",
                json!({"preview":"error: quoted text", "isError":false, "executed":true}),
            ),
        ] {
            let event = append_run_event_conn(
                &conn,
                AppendRunEventInput {
                    id: Some(format!("event-{id}")),
                    run_id: run.id.clone(),
                    thread_id: thread.id.clone(),
                    sequence: None,
                    event_type: "tool_result".into(),
                    summary: "Recorded inspect result".into(),
                    detail: json!({"phase":"result", "toolName":"inspect"}),
                    group_id: None,
                    parent_event_id: None,
                    started_at: None,
                    finished_at: None,
                    status: Some(status.into()),
                },
            )
            .unwrap();
            record_tool_call_conn(
                &conn,
                RecordToolCallInput {
                    id: Some(id.into()),
                    run_id: run.id.clone(),
                    event_id: event.id,
                    tool_name: "inspect".into(),
                    status: status.into(),
                    input_summary: None,
                    input_json: None,
                    output_summary: None,
                    output_json: Some(output),
                    started_at: None,
                    finished_at: None,
                },
            )
            .unwrap();
        }
        projection::rebuild_thread_projection_conn(&conn, &thread.id).unwrap();
        let calls = list_tool_calls_conn(&conn, &run.id).unwrap();
        assert_eq!(calls.len(), 3);
        for (id, status, outcome) in [
            ("legacy", "complete", None),
            ("rejected", "failed", Some(true)),
            ("successful", "complete", Some(false)),
        ] {
            let call = calls.iter().find(|call| call.id == id).unwrap();
            assert_eq!(call.status, status);
            assert_eq!(
                call.output_json
                    .as_ref()
                    .and_then(|output| output.get("executed"))
                    .and_then(Value::as_bool),
                outcome.map(|is_error| !is_error)
            );
            assert_eq!(
                call.output_json
                    .as_ref()
                    .and_then(|output| output.get("isError"))
                    .and_then(Value::as_bool),
                outcome
            );
        }
    }

    #[test]
    fn tool_call_input_round_trips_through_finish_phase() {
        let conn = fresh_conn();
        let thread = ensure_test_thread(&conn, "thread-tool-input", None);
        let user_message = append_user(&conn, &thread, "msg-tool-input", "Inspect the sheet");
        let run = start_test_run(&conn, &thread, &user_message, "run-tool-input");
        let start_event = append_run_event_conn(
            &conn,
            AppendRunEventInput {
                id: Some("event-tool-input-start".to_string()),
                run_id: run.id.clone(),
                thread_id: thread.id.clone(),
                sequence: None,
                event_type: "tool_call".to_string(),
                summary: "Started inspect".to_string(),
                detail: json!({ "toolName": "inspect" }),
                group_id: None,
                parent_event_id: None,
                started_at: None,
                finished_at: None,
                status: Some("running".to_string()),
            },
        )
        .expect("append start event");

        let full_input = json!({
            "target": "workbook",
            "range": "Model!A1:F120",
            "mode": "formulas",
        });
        let call_started = start_event.started_at;
        let execution_finished = call_started + chrono::Duration::seconds(2);
        record_tool_call_conn(
            &conn,
            RecordToolCallInput {
                id: Some("tool-round-trip".to_string()),
                run_id: run.id.clone(),
                event_id: start_event.id,
                tool_name: "inspect".to_string(),
                status: "running".to_string(),
                input_summary: Some("Model!A1:F120".to_string()),
                input_json: Some(full_input.clone()),
                output_summary: None,
                output_json: None,
                started_at: Some(call_started),
                finished_at: None,
            },
        )
        .expect("record start phase");

        let finish_event = append_run_event_conn(
            &conn,
            AppendRunEventInput {
                id: Some("event-tool-input-finish".to_string()),
                run_id: run.id.clone(),
                thread_id: thread.id.clone(),
                sequence: None,
                event_type: "tool_result".to_string(),
                summary: "Finished inspect".to_string(),
                detail: json!({ "toolName": "inspect" }),
                group_id: None,
                parent_event_id: None,
                started_at: None,
                finished_at: None,
                status: Some("complete".to_string()),
            },
        )
        .expect("append finish event");

        let finished = record_tool_call_conn(
            &conn,
            RecordToolCallInput {
                id: Some("tool-round-trip".to_string()),
                run_id: run.id.clone(),
                event_id: finish_event.id,
                tool_name: "inspect".to_string(),
                status: "complete".to_string(),
                input_summary: None,
                input_json: None,
                output_summary: Some("120 rows".to_string()),
                output_json: Some(json!({ "preview": "120 rows" })),
                // The terminal event can be published after execution ends.
                started_at: Some(call_started + chrono::Duration::seconds(5)),
                finished_at: Some(execution_finished),
            },
        )
        .expect("record finish phase");

        assert_eq!(finished.status, "complete");
        assert_eq!(finished.input_json, full_input);
        assert_eq!(finished.input_summary, "Model!A1:F120");
        assert_eq!(finished.output_summary.as_deref(), Some("120 rows"));
        assert_eq!(finished.started_at, call_started);
        assert_eq!(finished.finished_at, Some(execution_finished));
        let published = record_tool_call_conn(
            &conn,
            RecordToolCallInput {
                id: Some("tool-round-trip".to_string()),
                run_id: run.id.clone(),
                event_id: finished.event_id.clone(),
                tool_name: "inspect".to_string(),
                status: "complete".to_string(),
                input_summary: None,
                input_json: None,
                output_summary: Some("120 rows with citations".to_string()),
                output_json: None,
                started_at: Some(call_started + chrono::Duration::seconds(8)),
                finished_at: Some(call_started + chrono::Duration::seconds(7)),
            },
        )
        .expect("publish decorated result");
        assert_eq!(published.started_at, call_started);
        assert_eq!(published.finished_at, Some(execution_finished));
        projection::rebuild_thread_projection_conn(&conn, &thread.id)
            .expect("replay tool lifecycle");
        let reread = get_tool_call_conn(&conn, "tool-round-trip")
            .expect("load tool call")
            .expect("tool call exists");
        assert_eq!(reread.input_json, full_input);
        assert_eq!(reread.started_at, call_started);
        assert_eq!(reread.finished_at, Some(execution_finished));
    }

    #[test]
    fn replaying_pre_fix_finish_events_does_not_clobber_recorded_input() {
        // Pre-fix ledgers hold finish events whose payload carries the
        // fabricated `"input": {}`. Replaying them must keep the full input
        // that the started event in the same ledger still carries.
        let conn = fresh_conn();
        let thread = ensure_test_thread(&conn, "thread-tool-legacy", None);
        let user_message = append_user(&conn, &thread, "msg-tool-legacy", "Inspect the sheet");
        let run = start_test_run(&conn, &thread, &user_message, "run-tool-legacy");
        let start_event = append_run_event_conn(
            &conn,
            AppendRunEventInput {
                id: Some("event-tool-legacy-start".to_string()),
                run_id: run.id.clone(),
                thread_id: thread.id.clone(),
                sequence: None,
                event_type: "tool_call".to_string(),
                summary: "Started inspect".to_string(),
                detail: json!({ "toolName": "inspect" }),
                group_id: None,
                parent_event_id: None,
                started_at: None,
                finished_at: None,
                status: Some("running".to_string()),
            },
        )
        .expect("append start event");

        let full_input = json!({ "target": "workbook", "range": "Model!A1:F120" });
        for (event_type, status, input, input_summary) in [
            (
                LedgerEventType::ToolCallStarted,
                "running",
                full_input.clone(),
                json!("Model!A1:F120"),
            ),
            (
                LedgerEventType::ToolCallFinished,
                "complete",
                json!({}),
                json!("Result for inspect"),
            ),
        ] {
            ledger::append_event_conn(
                &conn,
                NewLedgerEvent {
                    id: None,
                    thread_id: thread.id.clone(),
                    branch_id: thread.active_branch_id.clone(),
                    run_id: Some(run.id.clone()),
                    parent_event_id: None,
                    causal_event_id: None,
                    event_type,
                    actor: LedgerActor::Tool,
                    status: Some(status.to_string()),
                    occurred_at: None,
                    payload: json!({
                        "toolCallId": "tool-legacy",
                        "runId": run.id,
                        "threadId": thread.id,
                        "eventId": start_event.id,
                        "toolName": "inspect",
                        "status": status,
                        "inputSummary": input_summary,
                        "input": input,
                    }),
                },
            )
            .expect("append lifecycle event");
        }

        repair_thread_projection_conn(&conn, &thread.id).expect("repair projection");
        let call = get_tool_call_conn(&conn, "tool-legacy")
            .expect("load tool call")
            .expect("tool call exists");
        assert_eq!(call.status, "complete");
        assert_eq!(call.input_json, full_input);
    }

    #[test]
    fn branch_summary_is_append_only_and_updates_branch_projection() {
        let conn = fresh_conn();
        let thread = ensure_test_thread(&conn, "thread-branch-summary", None);
        let branch_id = thread.active_branch_id.clone().expect("active branch");

        record_branch_summary_conn(
            &conn,
            RecordBranchSummaryInput {
                id: Some("evt-branch-summary".to_string()),
                thread_id: thread.id.clone(),
                branch_id: branch_id.clone(),
                summary: "The useful path through the work.".to_string(),
                title: Some("Useful path".to_string()),
                metadata: json!({ "summaryVersion": 1 }),
            },
        )
        .expect("record branch summary");

        let branch = ledger::get_branch_conn(&conn, &branch_id)
            .expect("load branch")
            .expect("branch exists");
        assert_eq!(branch.title.as_deref(), Some("Useful path"));
        assert_eq!(branch.metadata["summaryVersion"], 1);
        assert_eq!(
            ledger_event_count(&conn, &thread.id, "branch.summary_created"),
            1
        );
    }

    #[test]
    fn backfill_is_idempotent() {
        let conn = fresh_conn();
        let thread = ensure_test_thread(&conn, "thread-backfill-idempotent", None);
        append_user(&conn, &thread, "msg-backfill", "Backfill me");

        ledger::backfill_existing_conversation_ledger_conn(&conn).expect("first backfill");
        let count_after_first: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM conversation_ledger_events WHERE thread_id = ?1",
                [&thread.id],
                |row| row.get(0),
            )
            .expect("count after first");
        ledger::backfill_existing_conversation_ledger_conn(&conn).expect("second backfill");
        let count_after_second: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM conversation_ledger_events WHERE thread_id = ?1",
                [&thread.id],
                |row| row.get(0),
            )
            .expect("count after second");

        assert_eq!(count_after_second, count_after_first);
        assert_eq!(
            ledger_event_count(&conn, &thread.id, "ledger.backfilled"),
            1
        );
    }

    #[test]
    fn file_change_and_partial_output_commit_together_without_duplicates() {
        for condition in ["upsert", "rollback", "curated"] {
            let conn = fresh_conn();
            let thread = ensure_test_thread(&conn, "file-thread", None);
            let user = append_user(&conn, &thread, "file-request", "Synthetic output");
            let run = start_test_run(&conn, &thread, &user, "file-run");
            let path = std::path::Path::new("/synthetic/report.md");
            let output = |body: &str| {
                crate::conversation::file_outputs::snapshot(
                    &thread.id, &run.id, path, body, true, None,
                )
            };
            if condition == "rollback" {
                conn.execute_batch("CREATE TEMP TRIGGER fail_partial BEFORE INSERT ON conversation_ledger_events WHEN NEW.event_type='output.created' BEGIN SELECT RAISE(ABORT,'synthetic projection failure'); END;").unwrap();
            }
            if condition == "curated" {
                let mut manual = output("curated");
                manual.id = Some("manual-output".into());
                manual.content = json!({"body":"curated","metadata":{"source":"present_output"}});
                create_thread_output_conn(&conn, manual).unwrap();
            }
            let first = crate::storage::file_changes::record_change_with_output_conn(
                &conn,
                "file-session",
                "/synthetic/report.md",
                "created",
                1,
                0,
                None,
                Some(output("first")),
            );
            let count = || {
                conn.query_row("SELECT COUNT(*) FROM file_changes", [], |row| {
                    row.get::<_, i64>(0)
                })
                .unwrap()
            };
            if condition == "rollback" {
                assert!(first.is_err());
                assert_eq!(count(), 0);
                assert!(list_thread_outputs_conn(&conn, &thread.id)
                    .unwrap()
                    .is_empty());
                continue;
            }
            first.unwrap();
            crate::storage::file_changes::record_change_with_output_conn(
                &conn,
                "file-session",
                "/synthetic/report.md",
                "modified",
                1,
                1,
                None,
                Some(output("second")),
            )
            .unwrap();
            assert_eq!(count(), 2);
            let outputs = list_thread_outputs_conn(&conn, &thread.id).unwrap();
            assert_eq!(outputs.len(), 1);
            assert_eq!(
                outputs[0].content["body"],
                if condition == "curated" {
                    "curated"
                } else {
                    "second"
                }
            );
            assert_eq!(outputs[0].status, "partial");
            let files_before = count();
            sweep_interrupted_runs_conn(&conn).unwrap();
            assert!(sweep_interrupted_runs_conn(&conn).unwrap().is_empty());
            assert_eq!(count(), files_before);
            assert_eq!(
                list_thread_outputs_conn(&conn, &thread.id).unwrap().len(),
                1
            );
        }
    }

    #[test]
    fn killed_workroom_runs_recover_partial_history_once_in_every_mode() {
        for repeat in 1..=3 {
            for mode in ["work", "plan", "code", "grounded_research"] {
                let root = tempfile::Builder::new()
                    .prefix("glasswork-run-crash-")
                    .tempdir()
                    .unwrap()
                    .keep();
                std::fs::write(
                    root.join("case.json"),
                    serde_json::to_vec_pretty(&json!({"mode":mode,"repeat":repeat})).unwrap(),
                )
                .unwrap();
                crate::test_process::kill_at_checkpoint(
                    "conversation::store::tests::workroom_crash_child",
                    &root,
                );
                let conn = rusqlite::Connection::open(root.join("database.sqlite")).unwrap();
                let before = get_run_conn(&conn, "interrupted").unwrap().unwrap();
                assert_eq!(before.status, "running");
                assert_eq!(before.mode, mode);
                let outputs_before = list_thread_outputs_conn(&conn, "thread-crash").unwrap();
                let swept = sweep_interrupted_runs_conn(&conn).unwrap();
                assert_eq!(swept.len(), 1);
                assert_eq!(swept[0].status, "failed");
                assert_eq!(swept[0].error_code.as_deref(), Some(APP_QUIT_ERROR_CODE));
                let outputs = list_thread_outputs_conn(&conn, "thread-crash").unwrap();
                assert_eq!(
                    serde_json::to_value(&outputs_before).unwrap(),
                    serde_json::to_value(&outputs).unwrap()
                );
                let completed = get_run_conn(&conn, "completed").unwrap().unwrap();
                assert_eq!(completed.status, "complete");
                assert!(sweep_interrupted_runs_conn(&conn).unwrap().is_empty());
                assert_eq!(ledger_event_count(&conn, "thread-crash", "run.failed"), 1);
                let integrity: String = conn
                    .query_row("PRAGMA integrity_check", [], |r| r.get(0))
                    .unwrap();
                assert_eq!(integrity, "ok");
                let result = json!({"mode":mode,"repeat":repeat,"passed":true,"run":swept[0],"outputs":outputs,"completed_control":completed,"integrity":integrity});
                std::fs::write(
                    root.join("result.json"),
                    serde_json::to_vec_pretty(&result).unwrap(),
                )
                .unwrap();
                println!("RUN_CRASH_EVIDENCE {}", root.display());
            }
        }
    }

    #[test]
    #[ignore = "bounded subprocess helper for Workroom crash recovery"]
    fn workroom_crash_child() {
        let root = std::path::PathBuf::from(std::env::var_os("GLASSWORK_CRASH_FIXTURE").unwrap());
        let case: Value =
            serde_json::from_slice(&std::fs::read(root.join("case.json")).unwrap()).unwrap();
        let conn = rusqlite::Connection::open(root.join("database.sqlite")).unwrap();
        crate::storage::db::run_migrations(&conn).unwrap();
        let thread = ensure_thread_conn(
            &conn,
            EnsureThreadInput {
                id: "thread-crash".into(),
                project_id: None,
                title: Some("Synthetic crash fixture".into()),
                mode: Some(case["mode"].as_str().unwrap().into()),
            },
        )
        .unwrap();
        let user = append_user(&conn, &thread, "request", "Synthetic unfinished request");
        let run = start_test_run(&conn, &thread, &user, "interrupted");
        create_thread_output_conn(&conn,CreateThreadOutputInput{id:Some("partial".into()),thread_id:thread.id.clone(),run_id:Some(run.id.clone()),kind:"document".into(),title:"Preserved synthetic partial result".into(),status:Some("partial".into()),path:None,content:json!({"body":"Verified partial input total: 60. Remaining work unfinished."})}).unwrap();
        let other = ensure_test_thread(&conn, "thread-control", None);
        let user = append_user(&conn, &other, "control-request", "Completed control");
        let control = start_test_run(&conn, &other, &user, "completed");
        finish_run_conn(
            &conn,
            FinishRunInput {
                run_id: control.id,
                status: "complete".into(),
                assistant_message_id: None,
                error_code: None,
                error_message: None,
                finished_at: None,
            },
        )
        .unwrap();
        crate::test_process::checkpoint(&root);
    }

    #[test]
    fn restart_closes_inflight_tool_receipts_without_claiming_effects_or_replaying() {
        let conn = fresh_conn();
        let thread = ensure_test_thread(&conn, "thread-inflight", None);
        let user = append_user(&conn, &thread, "msg-inflight", "Synthetic export");
        let run = start_test_run(&conn, &thread, &user, "run-inflight");
        let event = append_run_event_conn(
            &conn,
            AppendRunEventInput {
                id: None,
                run_id: run.id.clone(),
                thread_id: thread.id.clone(),
                sequence: None,
                event_type: "tool_call".into(),
                summary: "Exporting".into(),
                detail: json!({"toolName":"spreadsheet_edit"}),
                group_id: None,
                parent_event_id: None,
                started_at: None,
                finished_at: None,
                status: Some("running".into()),
            },
        )
        .unwrap();
        record_tool_call_conn(
            &conn,
            RecordToolCallInput {
                id: Some("inflight-call".into()),
                run_id: run.id.clone(),
                event_id: event.id.clone(),
                tool_name: "spreadsheet_edit".into(),
                status: "running".into(),
                input_summary: Some("Synthetic export".into()),
                input_json: Some(json!({"path":"synthetic.xlsx"})),
                output_summary: None,
                output_json: None,
                started_at: Some(event.started_at),
                finished_at: None,
            },
        )
        .unwrap();
        assert_eq!(sweep_interrupted_runs_conn(&conn).unwrap().len(), 1);
        let call = get_tool_call_conn(&conn, "inflight-call").unwrap().unwrap();
        assert_eq!(call.status, "interrupted");
        assert_eq!(call.input_json, json!({"path":"synthetic.xlsx"}));
        assert_eq!(call.output_json.unwrap()["effectsConfirmed"], false);
        assert!(call.finished_at.is_some());
        assert_eq!(
            get_run_event_conn(&conn, &event.id)
                .unwrap()
                .unwrap()
                .status,
            "interrupted"
        );
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM conversation_ledger_events",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(sweep_interrupted_runs_conn(&conn).unwrap().is_empty());
        assert_eq!(
            conn.query_row(
                "SELECT COUNT(*) FROM conversation_ledger_events",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            count
        );
        repair_thread_projection_conn(&conn, &thread.id).unwrap();
        assert_eq!(
            get_tool_call_conn(&conn, "inflight-call")
                .unwrap()
                .unwrap()
                .status,
            "interrupted"
        );
    }

    #[test]
    fn startup_sweep_marks_running_runs_interrupted_at_their_last_ledger_activity() {
        let conn = fresh_conn();
        let thread = ensure_test_thread(&conn, "thread-sweep", None);
        let user_message = append_user(&conn, &thread, "msg-sweep-1", "Do the work");

        // A historical orphan: started, produced partial events, never
        // finished (the app quit mid-run in an earlier session).
        let orphan = start_test_run(&conn, &thread, &user_message, "run-sweep-orphan");
        let last_activity = orphan.started_at + chrono::Duration::seconds(42);
        append_run_event_conn(
            &conn,
            AppendRunEventInput {
                id: Some("evt-sweep-partial".to_string()),
                run_id: orphan.id.clone(),
                thread_id: thread.id.clone(),
                sequence: None,
                event_type: "tool_call".to_string(),
                summary: "Edited files".to_string(),
                detail: json!({ "toolName": "file_write" }),
                group_id: None,
                parent_event_id: None,
                started_at: Some(last_activity),
                finished_at: None,
                status: Some("complete".to_string()),
            },
        )
        .expect("append partial event");

        // A run that finished normally must stay untouched. It lives on its
        // own thread: start_run refuses a second run while one is in flight
        // on the same thread, and the sweep is global anyway.
        let other_thread = ensure_test_thread(&conn, "thread-sweep-other", None);
        let other_message = append_user(&conn, &other_thread, "msg-sweep-2", "Other work");
        let finished = start_test_run(&conn, &other_thread, &other_message, "run-sweep-finished");
        finish_run_conn(
            &conn,
            FinishRunInput {
                run_id: finished.id.clone(),
                status: "complete".to_string(),
                assistant_message_id: None,
                error_code: None,
                error_message: None,
                finished_at: None,
            },
        )
        .expect("finish complete run");

        let swept = sweep_interrupted_runs_conn(&conn).expect("sweep");
        assert_eq!(
            swept.iter().map(|run| run.id.as_str()).collect::<Vec<_>>(),
            vec!["run-sweep-orphan"]
        );

        let interrupted = get_run_conn(&conn, "run-sweep-orphan")
            .expect("load orphan")
            .expect("orphan exists");
        assert_eq!(interrupted.status, "failed");
        assert_eq!(interrupted.error_code.as_deref(), Some(APP_QUIT_ERROR_CODE));
        // Finished at the last durable event, not at sweep time: the
        // recorded duration covers the work that actually happened.
        assert_eq!(interrupted.finished_at, Some(last_activity));
        assert_eq!(interrupted.duration_ms, Some(42_000));
        assert_eq!(ledger_event_count(&conn, &thread.id, "run.failed"), 1);

        let untouched = get_run_conn(&conn, "run-sweep-finished")
            .expect("load finished")
            .expect("finished exists");
        assert_eq!(untouched.status, "complete");
        assert_eq!(untouched.error_code, None);

        // Idempotent: a second sweep finds nothing and appends nothing.
        let swept_again = sweep_interrupted_runs_conn(&conn).expect("second sweep");
        assert!(swept_again.is_empty());
        assert_eq!(ledger_event_count(&conn, &thread.id, "run.failed"), 1);
    }

    #[test]
    fn startup_sweep_marks_a_run_whose_project_was_deleted() {
        // Field shape: a thread whose ledger payloads reference a project
        // deleted after those events were written. Deleting the project
        // nulled the live rows via ON DELETE SET NULL, but the payloads keep
        // the stale projectId. Once the projection resolves those ids to
        // NULL, the rebuild succeeds and the orphaned run is swept like any
        // other — where it used to be skipped and stranded as 'running'.
        let conn = fresh_conn();

        seed_project(&conn, "project-doomed");
        let orphaned_thread =
            ensure_test_thread(&conn, "thread-sweep-orphaned", Some("project-doomed"));
        let orphaned_message =
            append_user(&conn, &orphaned_thread, "msg-sweep-orphaned", "Doomed work");
        start_test_run(
            &conn,
            &orphaned_thread,
            &orphaned_message,
            "run-sweep-orphaned",
        );
        conn.execute("DELETE FROM projects WHERE id = 'project-doomed'", [])
            .expect("delete project");

        let healthy_thread = ensure_test_thread(&conn, "thread-sweep-healthy", None);
        let healthy_message =
            append_user(&conn, &healthy_thread, "msg-sweep-healthy", "Healthy work");
        start_test_run(
            &conn,
            &healthy_thread,
            &healthy_message,
            "run-sweep-healthy",
        );

        let mut swept = sweep_interrupted_runs_conn(&conn).expect("sweep");
        swept.sort_by(|a, b| a.id.cmp(&b.id));
        assert_eq!(
            swept.iter().map(|run| run.id.as_str()).collect::<Vec<_>>(),
            vec!["run-sweep-healthy", "run-sweep-orphaned"]
        );

        let orphaned = get_run_conn(&conn, "run-sweep-orphaned")
            .expect("load orphaned")
            .expect("orphaned exists");
        assert_eq!(orphaned.status, "failed");
        assert_eq!(orphaned.error_code.as_deref(), Some(APP_QUIT_ERROR_CODE));

        // The rebuild matched ON DELETE SET NULL: the projected thread lost
        // the ghost project id instead of failing its foreign key.
        let thread_project: Option<String> = conn
            .query_row(
                "SELECT project_id FROM workroom_threads WHERE id = ?1",
                [&orphaned_thread.id],
                |row| row.get(0),
            )
            .expect("thread row");
        assert_eq!(thread_project, None);
    }

    #[test]
    fn projection_rebuild_survives_a_deleted_project() {
        // Ledger payloads are immutable: a thread + run written while a
        // project existed keep that projectId forever. Deleting the project
        // nulls the live rows via ON DELETE SET NULL, but a rebuild would
        // otherwise replay the stale projectId and violate the projects
        // foreign key inside the deferred-FK savepoint.
        let conn = fresh_conn();

        seed_project(&conn, "project-gone");
        let thread = ensure_test_thread(&conn, "thread-orphaned-project", Some("project-gone"));
        let user_message = append_user(&conn, &thread, "msg-orphaned", "Work under a project");
        start_test_run(&conn, &thread, &user_message, "run-orphaned");

        conn.execute("DELETE FROM projects WHERE id = 'project-gone'", [])
            .expect("delete project");

        let report = projection::rebuild_thread_projection_conn(&conn, &thread.id)
            .expect("rebuild survives the deleted project");
        assert_eq!(report.thread_id, thread.id);
        assert_eq!(report.run_count, 1);

        // Every projected row matches the ON DELETE SET NULL semantics the
        // live rows already had: project_id is NULL, not the ghost id.
        let thread_project: Option<String> = conn
            .query_row(
                "SELECT project_id FROM workroom_threads WHERE id = ?1",
                [&thread.id],
                |row| row.get(0),
            )
            .expect("thread row");
        assert_eq!(thread_project, None);

        let message_project: Option<String> = conn
            .query_row(
                "SELECT project_id FROM thread_messages WHERE id = 'msg-orphaned'",
                [],
                |row| row.get(0),
            )
            .expect("message row");
        assert_eq!(message_project, None);

        let run_project: Option<String> = conn
            .query_row(
                "SELECT project_id FROM thread_runs WHERE id = 'run-orphaned'",
                [],
                |row| row.get(0),
            )
            .expect("run row");
        assert_eq!(run_project, None);

        // No dangling references survive the rebuild.
        let violations: i64 = conn
            .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
                row.get(0)
            })
            .expect("foreign key check");
        assert_eq!(violations, 0);
    }
}
