use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::error::Error;
use uuid::Uuid;

pub type LedgerResult<T> = Result<T, Box<dyn Error + Send + Sync>>;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LedgerEvent {
    pub id: String,
    pub thread_id: String,
    pub branch_id: Option<String>,
    pub run_id: Option<String>,
    pub parent_event_id: Option<String>,
    pub causal_event_id: Option<String>,
    pub sequence: i64,
    pub event_type: String,
    pub actor: String,
    pub status: Option<String>,
    pub occurred_at: DateTime<Utc>,
    pub payload: Value,
    pub payload_sha256: String,
    pub schema_version: i64,
}

#[derive(Debug, Clone)]
pub struct NewLedgerEvent {
    pub id: Option<String>,
    pub thread_id: String,
    pub branch_id: Option<String>,
    pub run_id: Option<String>,
    pub parent_event_id: Option<String>,
    pub causal_event_id: Option<String>,
    pub event_type: LedgerEventType,
    pub actor: LedgerActor,
    pub status: Option<String>,
    pub occurred_at: Option<DateTime<Utc>>,
    pub payload: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ConversationBranch {
    pub id: String,
    pub thread_id: String,
    pub parent_branch_id: Option<String>,
    pub root_message_id: Option<String>,
    pub forked_from_message_id: Option<String>,
    pub active_leaf_message_id: Option<String>,
    pub title: Option<String>,
    pub status: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub archived_at: Option<DateTime<Utc>>,
    pub metadata: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LedgerEventType {
    ThreadCreated,
    ThreadEnsured,
    ThreadRenamed,
    ThreadPinned,
    ThreadSortOrderChanged,
    ThreadArchived,
    ThreadModeChanged,
    BranchCreated,
    BranchActiveChanged,
    BranchSummaryCreated,
    MessageAppended,
    MessagePartDelta,
    MessageCompleted,
    MessageFailed,
    MessageRedacted,
    RunStarted,
    RunArtifactOutputsSelected,
    RunArtifactOutputsCleared,
    RunContextBuilt,
    RunModelRequestStarted,
    RunUsageRecorded,
    RunFinished,
    RunFailed,
    RunCancelled,
    RetryRequested,
    RetryStarted,
    ToolCallPrepared,
    ToolCallStarted,
    ToolCallPartial,
    ToolCallFinished,
    ToolResultAppended,
    ApprovalRequested,
    ApprovalResolved,
    ContextSnapshotRecorded,
    CompactionRequested,
    CompactionCreated,
    OutputCreated,
    OutputDelta,
    OutputFinalized,
    SourceRefAdded,
    CitationAdded,
    LedgerBackfilled,
    LegacyUnknown,
    ErrorObserved,
    Custom(String),
}

impl LedgerEventType {
    pub fn as_str(&self) -> &str {
        match self {
            Self::ThreadCreated => "thread.created",
            Self::ThreadEnsured => "thread.ensured",
            Self::ThreadRenamed => "thread.renamed",
            Self::ThreadPinned => "thread.pinned",
            Self::ThreadSortOrderChanged => "thread.sort_order_changed",
            Self::ThreadArchived => "thread.archived",
            Self::ThreadModeChanged => "thread.mode_changed",
            Self::BranchCreated => "branch.created",
            Self::BranchActiveChanged => "branch.active_changed",
            Self::BranchSummaryCreated => "branch.summary_created",
            Self::MessageAppended => "message.appended",
            Self::MessagePartDelta => "message.part_delta",
            Self::MessageCompleted => "message.completed",
            Self::MessageFailed => "message.failed",
            Self::MessageRedacted => "message.redacted",
            Self::RunStarted => "run.started",
            Self::RunArtifactOutputsSelected => "run.artifact_outputs_selected",
            Self::RunArtifactOutputsCleared => "run.artifact_outputs_cleared",
            Self::RunContextBuilt => "run.context_built",
            Self::RunModelRequestStarted => "run.model_request_started",
            Self::RunUsageRecorded => "run.usage_recorded",
            Self::RunFinished => "run.finished",
            Self::RunFailed => "run.failed",
            Self::RunCancelled => "run.cancelled",
            Self::RetryRequested => "retry.requested",
            Self::RetryStarted => "retry.started",
            Self::ToolCallPrepared => "tool_call.prepared",
            Self::ToolCallStarted => "tool_call.started",
            Self::ToolCallPartial => "tool_call.partial",
            Self::ToolCallFinished => "tool_call.finished",
            Self::ToolResultAppended => "tool_result.appended",
            Self::ApprovalRequested => "approval.requested",
            Self::ApprovalResolved => "approval.resolved",
            Self::ContextSnapshotRecorded => "context.snapshot_recorded",
            Self::CompactionRequested => "compaction.requested",
            Self::CompactionCreated => "compaction.created",
            Self::OutputCreated => "output.created",
            Self::OutputDelta => "output.delta",
            Self::OutputFinalized => "output.finalized",
            Self::SourceRefAdded => "source_ref.added",
            Self::CitationAdded => "citation.added",
            Self::LedgerBackfilled => "ledger.backfilled",
            Self::LegacyUnknown => "legacy.unknown",
            Self::ErrorObserved => "error.observed",
            Self::Custom(value) => value.as_str(),
        }
    }

    fn allows_missing_thread_projection(&self) -> bool {
        matches!(self, Self::ThreadCreated | Self::ThreadEnsured)
    }

    fn allows_missing_branch_projection(&self) -> bool {
        matches!(self, Self::BranchCreated)
    }

    fn allows_missing_run_projection(&self) -> bool {
        matches!(self, Self::RunStarted | Self::RetryStarted)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LedgerActor {
    User,
    Assistant,
    Agent,
    System,
    Tool,
    Connector,
    Custom(String),
}

impl LedgerActor {
    pub fn as_str(&self) -> &str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::Agent => "agent",
            Self::System => "system",
            Self::Tool => "tool",
            Self::Connector => "connector",
            Self::Custom(value) => value.as_str(),
        }
    }
}

pub fn with_conversation_savepoint<T>(
    conn: &rusqlite::Connection,
    operation: impl FnOnce() -> LedgerResult<T>,
) -> LedgerResult<T> {
    // A top-level SAVEPOINT starts a deferred transaction. Reading a branch
    // before writing can then fail to upgrade its WAL snapshot without ever
    // invoking SQLite's busy handler. Reserve the writer at the outer boundary
    // while retaining nested savepoints and their independent rollback.
    if conn.is_autocommit() {
        let tx =
            rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
        tx.execute("PRAGMA defer_foreign_keys = ON", [])?;
        let result = operation()?;
        tx.commit()?;
        return Ok(result);
    }
    let name = format!("gw_conversation_{}", Uuid::new_v4().simple());
    conn.execute_batch(&format!("SAVEPOINT {name}"))?;
    conn.execute("PRAGMA defer_foreign_keys = ON", [])?;
    let result = operation();
    match result {
        Ok(value) => match conn.execute_batch(&format!("RELEASE SAVEPOINT {name}")) {
            Ok(()) => Ok(value),
            Err(error) => {
                let _ = conn.execute_batch(&format!("ROLLBACK TO SAVEPOINT {name}"));
                let _ = conn.execute_batch(&format!("RELEASE SAVEPOINT {name}"));
                Err(error.into())
            }
        },
        Err(error) => {
            let _ = conn.execute_batch(&format!("ROLLBACK TO SAVEPOINT {name}"));
            let _ = conn.execute_batch(&format!("RELEASE SAVEPOINT {name}"));
            Err(error)
        }
    }
}

pub fn append_event_conn(
    conn: &rusqlite::Connection,
    event: NewLedgerEvent,
) -> LedgerResult<LedgerEvent> {
    let thread_id = clean_required(&event.thread_id, "thread_id")?;
    let branch_id = clean_optional(event.branch_id);
    let run_id = clean_optional(event.run_id);
    let event_type = event.event_type.as_str().to_string();
    let actor = event.actor.as_str().to_string();

    if !event.event_type.allows_missing_thread_projection() && !thread_exists(conn, &thread_id)? {
        return Err(format!("thread {thread_id} does not exist").into());
    }
    if let Some(branch_id) = branch_id.as_deref() {
        if !event.event_type.allows_missing_branch_projection()
            && !branch_belongs_to_thread(conn, branch_id, &thread_id)?
        {
            return Err(format!("branch {branch_id} does not belong to thread {thread_id}").into());
        }
    }
    if let Some(run_id) = run_id.as_deref() {
        if !event.event_type.allows_missing_run_projection()
            && !run_belongs_to_thread(conn, run_id, &thread_id)?
        {
            return Err(format!("run {run_id} does not belong to thread {thread_id}").into());
        }
    }

    let id = clean_optional(event.id).unwrap_or_else(|| format!("evt_{}", Uuid::new_v4()));
    let payload_json = canonical_payload_json(&event.payload)?;
    let payload_sha256 = sha256_hex(payload_json.as_bytes());

    if let Some(existing) = get_ledger_event_conn(conn, &id)? {
        if existing.payload_sha256 == payload_sha256 {
            return Ok(existing);
        }
        return Err(format!("ledger event {id} already exists with a different payload").into());
    }

    with_conversation_savepoint(conn, || {
        // Ordinary appends do not change the already projected prefix. The
        // defensive INSERT trigger invalidates its stamp nonetheless; retain
        // that exact watermark only across this canonical, atomic append.
        // Raw ledger writes and projected-table mutations still lose the stamp
        // and require a full rebuild. Backfill migration 57 also calls here,
        // before migration 67 creates the watermark table.
        let has_projection_state: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master
             WHERE type = 'table' AND name = 'conversation_projection_state')",
            [],
            |row| row.get(0),
        )?;
        let applied_sequence: Option<i64> = if has_projection_state {
            conn.query_row(
                "SELECT last_ledger_sequence FROM conversation_projection_state
                 WHERE thread_id = ?1",
                [&thread_id],
                |row| row.get(0),
            )
            .optional()?
        } else {
            None
        };
        let sequence: i64 = conn.query_row(
            "SELECT COALESCE(MAX(sequence), 0) + 1
         FROM conversation_ledger_events
         WHERE thread_id = ?1",
            [&thread_id],
            |row| row.get(0),
        )?;
        let occurred_at = event.occurred_at.unwrap_or_else(Utc::now);

        conn.execute(
            "INSERT INTO conversation_ledger_events
         (id, thread_id, branch_id, run_id, parent_event_id, causal_event_id, sequence,
          event_type, actor, status, occurred_at, payload_json, payload_sha256, schema_version)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, 1)",
            rusqlite::params![
                id,
                thread_id,
                branch_id,
                run_id,
                clean_optional(event.parent_event_id),
                clean_optional(event.causal_event_id),
                sequence,
                event_type,
                actor,
                clean_optional(event.status),
                occurred_at.to_rfc3339(),
                payload_json,
                payload_sha256,
            ],
        )?;

        if let Some(applied_sequence) = applied_sequence {
            conn.execute(
                "INSERT INTO conversation_projection_state (thread_id, last_ledger_sequence)
             VALUES (?1, ?2) ON CONFLICT(thread_id) DO UPDATE SET
                last_ledger_sequence = excluded.last_ledger_sequence",
                rusqlite::params![thread_id, applied_sequence],
            )?;
        }

        get_ledger_event_conn(conn, &id)?.ok_or_else(|| "ledger event insert failed".into())
    })
}

pub fn get_ledger_event_conn(
    conn: &rusqlite::Connection,
    event_id: &str,
) -> LedgerResult<Option<LedgerEvent>> {
    conn.query_row(
        "SELECT id, thread_id, branch_id, run_id, parent_event_id, causal_event_id,
                sequence, event_type, actor, status, occurred_at, payload_json,
                payload_sha256, schema_version
         FROM conversation_ledger_events
         WHERE id = ?1",
        [event_id],
        row_to_ledger_event,
    )
    .optional()
    .map_err(Into::into)
}

pub fn list_thread_ledger_events_conn(
    conn: &rusqlite::Connection,
    thread_id: &str,
) -> LedgerResult<Vec<LedgerEvent>> {
    let mut stmt = conn.prepare(
        "SELECT id, thread_id, branch_id, run_id, parent_event_id, causal_event_id,
                sequence, event_type, actor, status, occurred_at, payload_json,
                payload_sha256, schema_version
         FROM conversation_ledger_events
         WHERE thread_id = ?1
         ORDER BY sequence ASC",
    )?;
    let rows = stmt
        .query_map([thread_id], row_to_ledger_event)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Events appended to a thread AFTER `sequence`, in order.
///
/// The projection uses this to catch up incrementally instead of replaying
/// a thread's whole history on every append.
pub fn list_thread_ledger_events_after_conn(
    conn: &rusqlite::Connection,
    thread_id: &str,
    sequence: i64,
) -> LedgerResult<Vec<LedgerEvent>> {
    let mut stmt = conn.prepare(
        "SELECT id, thread_id, branch_id, run_id, parent_event_id, causal_event_id,
                sequence, event_type, actor, status, occurred_at, payload_json,
                payload_sha256, schema_version
         FROM conversation_ledger_events
         WHERE thread_id = ?1 AND sequence > ?2
         ORDER BY sequence ASC",
    )?;
    let rows = stmt
        .query_map(rusqlite::params![thread_id, sequence], row_to_ledger_event)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub fn default_branch_id(thread_id: &str) -> String {
    format!("branch_default_{thread_id}")
}

pub fn get_branch_conn(
    conn: &rusqlite::Connection,
    branch_id: &str,
) -> LedgerResult<Option<ConversationBranch>> {
    conn.query_row(
        "SELECT id, thread_id, parent_branch_id, root_message_id, forked_from_message_id,
                active_leaf_message_id, title, status, created_at, updated_at, archived_at,
                metadata_json
         FROM thread_branches
         WHERE id = ?1",
        [branch_id],
        row_to_branch,
    )
    .optional()
    .map_err(Into::into)
}

pub(crate) fn ensure_default_branch_projection_conn(
    conn: &rusqlite::Connection,
    thread_id: &str,
) -> LedgerResult<ConversationBranch> {
    let thread_id = clean_required(thread_id, "thread_id")?;
    let (title, created_at, updated_at, active_leaf_message_id): (
        String,
        String,
        String,
        Option<String>,
    ) = conn.query_row(
        "SELECT title, created_at, updated_at, active_leaf_message_id
         FROM workroom_threads
         WHERE id = ?1",
        [&thread_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;
    if let Some(active_branch_id) = active_branch_id(conn, &thread_id)? {
        if let Some(branch) = get_branch_conn(conn, &active_branch_id)? {
            return Ok(branch);
        }
    }

    let branch_id = default_branch_id(&thread_id);
    let root_message_id = first_message_id(conn, &thread_id)?;
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "INSERT OR IGNORE INTO thread_branches
         (id, thread_id, parent_branch_id, root_message_id, forked_from_message_id,
          active_leaf_message_id, title, status, created_at, updated_at, metadata_json)
         VALUES (?1, ?2, NULL, ?3, NULL, ?4, ?5, 'active', ?6, ?7, '{}')",
        rusqlite::params![
            branch_id,
            thread_id,
            root_message_id,
            active_leaf_message_id,
            Some(format!("{title} default")),
            created_at,
            updated_at,
        ],
    )?;
    conn.execute(
        "UPDATE thread_branches
         SET active_leaf_message_id = COALESCE(active_leaf_message_id, ?1),
             updated_at = CASE WHEN updated_at IS NULL OR updated_at = '' THEN ?2 ELSE updated_at END
         WHERE id = ?3",
        rusqlite::params![active_leaf_message_id, now, branch_id],
    )?;
    conn.execute(
        "UPDATE workroom_threads
         SET active_branch_id = ?1
         WHERE id = ?2 AND active_branch_id IS NULL",
        rusqlite::params![branch_id, thread_id],
    )?;
    assign_default_branch_projection_conn(conn, &thread_id, &branch_id)?;

    get_branch_conn(conn, &branch_id)?.ok_or_else(|| "default branch projection failed".into())
}

pub(crate) fn assign_default_branch_projection_conn(
    conn: &rusqlite::Connection,
    thread_id: &str,
    branch_id: &str,
) -> LedgerResult<()> {
    conn.execute(
        "UPDATE thread_messages SET branch_id = ?1 WHERE thread_id = ?2 AND branch_id IS NULL",
        rusqlite::params![branch_id, thread_id],
    )?;
    conn.execute(
        "UPDATE thread_runs SET branch_id = ?1 WHERE thread_id = ?2 AND branch_id IS NULL",
        rusqlite::params![branch_id, thread_id],
    )?;
    conn.execute(
        "UPDATE run_events SET branch_id = ?1 WHERE thread_id = ?2 AND branch_id IS NULL",
        rusqlite::params![branch_id, thread_id],
    )?;
    conn.execute(
        "UPDATE thread_context_snapshots
         SET branch_id = ?1
         WHERE thread_id = ?2 AND branch_id IS NULL",
        rusqlite::params![branch_id, thread_id],
    )?;
    conn.execute(
        "UPDATE thread_outputs SET branch_id = ?1 WHERE thread_id = ?2 AND branch_id IS NULL",
        rusqlite::params![branch_id, thread_id],
    )?;
    conn.execute(
        "UPDATE citations
         SET branch_id = ?1
         WHERE branch_id IS NULL
           AND run_id IN (SELECT id FROM thread_runs WHERE thread_id = ?2)",
        rusqlite::params![branch_id, thread_id],
    )?;
    Ok(())
}

pub(crate) fn active_branch_id(
    conn: &rusqlite::Connection,
    thread_id: &str,
) -> LedgerResult<Option<String>> {
    conn.query_row(
        "SELECT active_branch_id FROM workroom_threads WHERE id = ?1",
        [thread_id],
        |row| row.get(0),
    )
    .optional()
    .map(|value| value.flatten())
    .map_err(Into::into)
}

/// Seed the ledger from the pre-ledger projection tables. FROZEN.
///
/// Migration 57 calls this INSIDE its transaction, so this is live domain
/// code running as part of a schema migration. That has a consequence worth
/// stating plainly: if this function's behaviour ever changes, migration 57
/// replays differently for a user upgrading tomorrow than for one who
/// upgraded last month, and the schema history stops being reproducible.
///
/// Treat it and its `append_*_backfill` helpers as frozen. They exist only
/// to seed databases created before the ledger existed; every later write
/// goes through the normal append path. If the ledger's shape changes, add a
/// NEW migration that transforms what this produced — do not edit this to
/// produce something different.
pub(crate) fn backfill_existing_conversation_ledger_conn(
    conn: &rusqlite::Connection,
) -> LedgerResult<()> {
    let thread_ids = {
        let mut stmt =
            conn.prepare("SELECT id FROM workroom_threads ORDER BY created_at ASC, id ASC")?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        rows
    };

    for thread_id in thread_ids {
        let branch = ensure_default_branch_projection_conn(conn, &thread_id)?;
        append_backfill_marker(conn, &thread_id)?;
        append_thread_backfill(conn, &thread_id)?;
        append_branch_backfill(conn, &branch)?;
        append_message_backfill(conn, &thread_id)?;
        append_run_backfill(conn, &thread_id)?;
        append_context_snapshot_backfill(conn, &thread_id)?;
        append_run_event_backfill(conn, &thread_id)?;
        append_tool_call_backfill(conn, &thread_id)?;
        append_output_backfill(conn, &thread_id)?;
        append_source_ref_backfill(conn, &thread_id)?;
        append_citation_backfill(conn, &thread_id)?;
    }
    Ok(())
}

fn append_backfill_marker(conn: &rusqlite::Connection, thread_id: &str) -> LedgerResult<()> {
    append_event_conn(
        conn,
        NewLedgerEvent {
            id: Some(deterministic_event_id("ledger", thread_id, "backfilled")),
            thread_id: thread_id.to_string(),
            branch_id: None,
            run_id: None,
            parent_event_id: None,
            causal_event_id: None,
            event_type: LedgerEventType::LedgerBackfilled,
            actor: LedgerActor::System,
            status: Some("complete".to_string()),
            occurred_at: None,
            payload: json!({
                "threadId": thread_id,
                "source": "sqlite_migration",
                "schemaVersion": 1,
            }),
        },
    )?;
    Ok(())
}

fn append_thread_backfill(conn: &rusqlite::Connection, thread_id: &str) -> LedgerResult<()> {
    let payload: Value = conn.query_row(
        "SELECT json_object(
            'threadId', id,
            'projectId', project_id,
            'title', title,
            'mode', mode,
            'pinned', pinned != 0,
            'sortOrder', sort_order,
            'createdAt', created_at,
            'updatedAt', updated_at,
            'archivedAt', archived_at,
            'activeBranchId', active_branch_id,
            'activeLeafMessageId', active_leaf_message_id,
            'lastRunId', last_run_id
         )
         FROM workroom_threads
         WHERE id = ?1",
        [thread_id],
        |row| parse_json_text(row, 0),
    )?;
    let occurred_at = payload_datetime(&payload, "createdAt");
    append_event_conn(
        conn,
        NewLedgerEvent {
            id: Some(deterministic_event_id(
                "workroom_threads",
                thread_id,
                "thread_created",
            )),
            thread_id: thread_id.to_string(),
            branch_id: None,
            run_id: None,
            parent_event_id: None,
            causal_event_id: None,
            event_type: LedgerEventType::ThreadCreated,
            actor: LedgerActor::System,
            status: Some("complete".to_string()),
            occurred_at,
            payload,
        },
    )?;
    Ok(())
}

fn append_branch_backfill(
    conn: &rusqlite::Connection,
    branch: &ConversationBranch,
) -> LedgerResult<()> {
    append_event_conn(
        conn,
        NewLedgerEvent {
            id: Some(deterministic_event_id(
                "thread_branches",
                &branch.id,
                "branch_created",
            )),
            thread_id: branch.thread_id.clone(),
            branch_id: Some(branch.id.clone()),
            run_id: None,
            parent_event_id: None,
            causal_event_id: None,
            event_type: LedgerEventType::BranchCreated,
            actor: LedgerActor::System,
            status: Some(branch.status.clone()),
            occurred_at: Some(branch.created_at),
            payload: json!({
                "branchId": branch.id,
                "threadId": branch.thread_id,
                "parentBranchId": branch.parent_branch_id,
                "rootMessageId": branch.root_message_id,
                "forkedFromMessageId": branch.forked_from_message_id,
                "activeLeafMessageId": branch.active_leaf_message_id,
                "title": branch.title,
                "status": branch.status,
                "createdAt": branch.created_at,
                "updatedAt": branch.updated_at,
                "archivedAt": branch.archived_at,
                "metadata": branch.metadata,
            }),
        },
    )?;
    Ok(())
}

fn append_message_backfill(conn: &rusqlite::Connection, thread_id: &str) -> LedgerResult<()> {
    let mut stmt = conn.prepare(
        "SELECT id, branch_id, run_id, created_at,
                json_object(
                    'messageId', id,
                    'threadId', thread_id,
                    'projectId', project_id,
                    'parentMessageId', parent_message_id,
                    'branchId', branch_id,
                    'role', role,
                    'mode', mode,
                    'content', content,
                    'contentFormat', content_format,
                    'status', status,
                    'source', source,
                    'createdAt', created_at,
                    'runId', run_id,
                    'retryOfMessageId', retry_of_message_id,
                    'metadata', json(metadata_json)
                )
         FROM thread_messages
         WHERE thread_id = ?1
         ORDER BY created_at ASC, id ASC",
    )?;
    let rows = stmt.query_map([thread_id], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, Option<String>>(1)?,
            row.get::<_, Option<String>>(2)?,
            parse_datetime(row.get::<_, String>(3)?.as_str())?,
            parse_json_text(row, 4)?,
        ))
    })?;
    for row in rows {
        let (id, branch_id, run_id, occurred_at, payload) = row?;
        append_event_conn(
            conn,
            NewLedgerEvent {
                id: Some(deterministic_event_id(
                    "thread_messages",
                    &id,
                    "message_appended",
                )),
                thread_id: thread_id.to_string(),
                branch_id,
                run_id,
                parent_event_id: None,
                causal_event_id: None,
                event_type: LedgerEventType::MessageAppended,
                actor: actor_for_payload_role(&payload),
                status: payload_string(&payload, "status"),
                occurred_at: Some(occurred_at),
                payload,
            },
        )?;
    }
    Ok(())
}

fn append_run_backfill(conn: &rusqlite::Connection, thread_id: &str) -> LedgerResult<()> {
    let mut stmt = conn.prepare(
        "SELECT id, branch_id, started_at, status,
                json_object(
                    'runId', id,
                    'threadId', thread_id,
                    'projectId', project_id,
                    'branchId', branch_id,
                    'userMessageId', user_message_id,
                    'assistantMessageId', assistant_message_id,
                    'mode', mode,
                    'provider', provider,
                    'model', model,
                    'status', status,
                    'startedAt', started_at,
                    'finishedAt', finished_at,
                    'durationMs', duration_ms,
                    'errorCode', error_code,
                    'errorMessage', error_message,
                    'retryOfRunId', retry_of_run_id,
                    'contextSnapshotId', context_snapshot_id,
                    'metadata', json(metadata_json)
                )
         FROM thread_runs
         WHERE thread_id = ?1
         ORDER BY started_at ASC, id ASC",
    )?;
    let rows = stmt.query_map([thread_id], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, Option<String>>(1)?,
            parse_datetime(row.get::<_, String>(2)?.as_str())?,
            row.get::<_, String>(3)?,
            parse_json_text(row, 4)?,
        ))
    })?;
    for row in rows {
        let (id, branch_id, occurred_at, status, payload) = row?;
        append_event_conn(
            conn,
            NewLedgerEvent {
                id: Some(deterministic_event_id("thread_runs", &id, "run_started")),
                thread_id: thread_id.to_string(),
                branch_id,
                run_id: Some(id),
                parent_event_id: None,
                causal_event_id: None,
                event_type: LedgerEventType::RunStarted,
                actor: LedgerActor::Agent,
                status: Some(status),
                occurred_at: Some(occurred_at),
                payload,
            },
        )?;
    }
    Ok(())
}

fn append_context_snapshot_backfill(
    conn: &rusqlite::Connection,
    thread_id: &str,
) -> LedgerResult<()> {
    let mut stmt = conn.prepare(
        "SELECT id, branch_id, run_id, created_at,
                json_object(
                    'snapshotId', id,
                    'threadId', thread_id,
                    'branchId', branch_id,
                    'runId', run_id,
                    'createdAt', created_at,
                    'strategy', strategy,
                    'tokenBudget', token_budget,
                    'messages', json(messages_json),
                    'sources', json(sources_json),
                    'omitted', json(omitted_json),
                    'summary', summary
                )
         FROM thread_context_snapshots
         WHERE thread_id = ?1
         ORDER BY created_at ASC, id ASC",
    )?;
    let rows = stmt.query_map([thread_id], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, Option<String>>(1)?,
            row.get::<_, String>(2)?,
            parse_datetime(row.get::<_, String>(3)?.as_str())?,
            parse_json_text(row, 4)?,
        ))
    })?;
    for row in rows {
        let (id, branch_id, run_id, occurred_at, payload) = row?;
        append_event_conn(
            conn,
            NewLedgerEvent {
                id: Some(deterministic_event_id(
                    "thread_context_snapshots",
                    &id,
                    "context_snapshot_recorded",
                )),
                thread_id: thread_id.to_string(),
                branch_id,
                run_id: Some(run_id),
                parent_event_id: None,
                causal_event_id: None,
                event_type: LedgerEventType::ContextSnapshotRecorded,
                actor: LedgerActor::System,
                status: Some("complete".to_string()),
                occurred_at: Some(occurred_at),
                payload,
            },
        )?;
    }
    Ok(())
}

fn append_run_event_backfill(conn: &rusqlite::Connection, thread_id: &str) -> LedgerResult<()> {
    let mut stmt = conn.prepare(
        "SELECT id, branch_id, run_id, started_at, event_type, status,
                json_object(
                    'eventId', id,
                    'threadId', thread_id,
                    'branchId', branch_id,
                    'runId', run_id,
                    'sequence', sequence,
                    'eventType', event_type,
                    'summary', summary,
                    'detail', json(detail_json),
                    'groupId', group_id,
                    'parentEventId', parent_event_id,
                    'startedAt', started_at,
                    'finishedAt', finished_at,
                    'status', status
                )
         FROM run_events
         WHERE thread_id = ?1
         ORDER BY run_id ASC, sequence ASC",
    )?;
    let rows = stmt.query_map([thread_id], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, Option<String>>(1)?,
            row.get::<_, String>(2)?,
            parse_datetime(row.get::<_, String>(3)?.as_str())?,
            row.get::<_, String>(4)?,
            row.get::<_, String>(5)?,
            parse_json_text(row, 6)?,
        ))
    })?;
    for row in rows {
        let (id, branch_id, run_id, occurred_at, event_type, status, payload) = row?;
        append_event_conn(
            conn,
            NewLedgerEvent {
                id: Some(deterministic_event_id(
                    "run_events",
                    &id,
                    "run_event_appended",
                )),
                thread_id: thread_id.to_string(),
                branch_id,
                run_id: Some(run_id),
                parent_event_id: None,
                causal_event_id: None,
                event_type: run_activity_ledger_type(&event_type),
                actor: LedgerActor::Agent,
                status: Some(status),
                occurred_at: Some(occurred_at),
                payload,
            },
        )?;
    }
    Ok(())
}

fn append_tool_call_backfill(conn: &rusqlite::Connection, thread_id: &str) -> LedgerResult<()> {
    let mut stmt = conn.prepare(
        "SELECT tc.id, re.branch_id, tc.run_id, tc.started_at, tc.status,
                json_object(
                    'toolCallId', tc.id,
                    'runId', tc.run_id,
                    'threadId', re.thread_id,
                    'branchId', re.branch_id,
                    'eventId', tc.event_id,
                    'toolName', tc.tool_name,
                    'status', tc.status,
                    'inputSummary', tc.input_summary,
                    'input', json(tc.input_json),
                    'outputSummary', tc.output_summary,
                    'output', CASE WHEN tc.output_json IS NULL THEN NULL ELSE json(tc.output_json) END,
                    'startedAt', tc.started_at,
                    'finishedAt', tc.finished_at
                )
         FROM tool_calls tc
         JOIN run_events re ON re.id = tc.event_id
         WHERE re.thread_id = ?1
         ORDER BY tc.started_at ASC, tc.id ASC",
    )?;
    let rows = stmt.query_map([thread_id], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, Option<String>>(1)?,
            row.get::<_, String>(2)?,
            parse_datetime(row.get::<_, String>(3)?.as_str())?,
            row.get::<_, String>(4)?,
            parse_json_text(row, 5)?,
        ))
    })?;
    for row in rows {
        let (id, branch_id, run_id, occurred_at, status, payload) = row?;
        append_event_conn(
            conn,
            NewLedgerEvent {
                id: Some(deterministic_event_id(
                    "tool_calls",
                    &id,
                    "tool_call_finished",
                )),
                thread_id: thread_id.to_string(),
                branch_id,
                run_id: Some(run_id),
                parent_event_id: None,
                causal_event_id: None,
                event_type: LedgerEventType::ToolCallFinished,
                actor: LedgerActor::Tool,
                status: Some(status),
                occurred_at: Some(occurred_at),
                payload,
            },
        )?;
    }
    Ok(())
}

fn append_output_backfill(conn: &rusqlite::Connection, thread_id: &str) -> LedgerResult<()> {
    let mut stmt = conn.prepare(
        "SELECT id, branch_id, run_id, created_at, status,
                json_object(
                    'outputId', id,
                    'threadId', thread_id,
                    'branchId', branch_id,
                    'runId', run_id,
                    'kind', kind,
                    'title', title,
                    'status', status,
                    'path', path,
                    'content', json(content_json),
                    'createdAt', created_at,
                    'updatedAt', updated_at
                )
         FROM thread_outputs
         WHERE thread_id = ?1
         ORDER BY created_at ASC, id ASC",
    )?;
    let rows = stmt.query_map([thread_id], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, Option<String>>(1)?,
            row.get::<_, Option<String>>(2)?,
            parse_datetime(row.get::<_, String>(3)?.as_str())?,
            row.get::<_, String>(4)?,
            parse_json_text(row, 5)?,
        ))
    })?;
    for row in rows {
        let (id, branch_id, run_id, occurred_at, status, payload) = row?;
        append_event_conn(
            conn,
            NewLedgerEvent {
                id: Some(deterministic_event_id(
                    "thread_outputs",
                    &id,
                    "output_created",
                )),
                thread_id: thread_id.to_string(),
                branch_id,
                run_id,
                parent_event_id: None,
                causal_event_id: None,
                event_type: LedgerEventType::OutputCreated,
                actor: LedgerActor::Agent,
                status: Some(status),
                occurred_at: Some(occurred_at),
                payload,
            },
        )?;
    }
    Ok(())
}

fn append_source_ref_backfill(conn: &rusqlite::Connection, thread_id: &str) -> LedgerResult<()> {
    let mut stmt = conn.prepare(
        "SELECT id,
                json_object(
                    'sourceRefId', id,
                    'projectId', project_id,
                    'threadId', thread_id,
                    'sourceType', source_type,
                    'title', title,
                    'uri', uri,
                    'trustedState', trusted_state,
                    'metadata', json(metadata_json)
                )
         FROM source_refs
         WHERE thread_id = ?1
         ORDER BY title ASC, id ASC",
    )?;
    let rows = stmt.query_map([thread_id], |row| {
        Ok((row.get::<_, String>(0)?, parse_json_text(row, 1)?))
    })?;
    for row in rows {
        let (id, payload) = row?;
        append_event_conn(
            conn,
            NewLedgerEvent {
                id: Some(deterministic_event_id(
                    "source_refs",
                    &id,
                    "source_ref_added",
                )),
                thread_id: thread_id.to_string(),
                branch_id: active_branch_id(conn, thread_id)?,
                run_id: None,
                parent_event_id: None,
                causal_event_id: None,
                event_type: LedgerEventType::SourceRefAdded,
                actor: LedgerActor::System,
                status: Some("complete".to_string()),
                occurred_at: None,
                payload,
            },
        )?;
    }
    Ok(())
}

fn append_citation_backfill(conn: &rusqlite::Connection, thread_id: &str) -> LedgerResult<()> {
    let mut stmt = conn.prepare(
        "SELECT c.id, c.branch_id, c.run_id, r.started_at,
                json_object(
                    'citationId', c.id,
                    'threadId', r.thread_id,
                    'branchId', c.branch_id,
                    'runId', c.run_id,
                    'assistantMessageId', c.assistant_message_id,
                    'sourceRefId', c.source_ref_id,
                    'displayNumber', c.display_number,
                    'quote', c.quote,
                    'locationLabel', c.location_label,
                    'sourceOffsetStart', c.source_offset_start,
                    'sourceOffsetEnd', c.source_offset_end,
                    'metadata', json(c.metadata_json)
                )
         FROM citations c
         JOIN thread_runs r ON r.id = c.run_id
         WHERE r.thread_id = ?1
         ORDER BY r.started_at ASC, c.display_number ASC, c.id ASC",
    )?;
    let rows = stmt.query_map([thread_id], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, Option<String>>(1)?,
            row.get::<_, String>(2)?,
            parse_datetime(row.get::<_, String>(3)?.as_str())?,
            parse_json_text(row, 4)?,
        ))
    })?;
    for row in rows {
        let (id, branch_id, run_id, occurred_at, payload) = row?;
        append_event_conn(
            conn,
            NewLedgerEvent {
                id: Some(deterministic_event_id("citations", &id, "citation_added")),
                thread_id: thread_id.to_string(),
                branch_id,
                run_id: Some(run_id),
                parent_event_id: None,
                causal_event_id: None,
                event_type: LedgerEventType::CitationAdded,
                actor: LedgerActor::System,
                status: Some("complete".to_string()),
                occurred_at: Some(occurred_at),
                payload,
            },
        )?;
    }
    Ok(())
}

fn row_to_ledger_event(row: &Row<'_>) -> rusqlite::Result<LedgerEvent> {
    Ok(LedgerEvent {
        id: row.get(0)?,
        thread_id: row.get(1)?,
        branch_id: row.get(2)?,
        run_id: row.get(3)?,
        parent_event_id: row.get(4)?,
        causal_event_id: row.get(5)?,
        sequence: row.get(6)?,
        event_type: row.get(7)?,
        actor: row.get(8)?,
        status: row.get(9)?,
        occurred_at: parse_datetime(row.get::<_, String>(10)?.as_str())?,
        payload: parse_json_text(row, 11)?,
        payload_sha256: row.get(12)?,
        schema_version: row.get(13)?,
    })
}

fn row_to_branch(row: &Row<'_>) -> rusqlite::Result<ConversationBranch> {
    Ok(ConversationBranch {
        id: row.get(0)?,
        thread_id: row.get(1)?,
        parent_branch_id: row.get(2)?,
        root_message_id: row.get(3)?,
        forked_from_message_id: row.get(4)?,
        active_leaf_message_id: row.get(5)?,
        title: row.get(6)?,
        status: row.get(7)?,
        created_at: parse_datetime(row.get::<_, String>(8)?.as_str())?,
        updated_at: parse_datetime(row.get::<_, String>(9)?.as_str())?,
        archived_at: row
            .get::<_, Option<String>>(10)?
            .as_deref()
            .map(parse_datetime)
            .transpose()?,
        metadata: parse_json_text(row, 11)?,
    })
}

fn thread_exists(conn: &rusqlite::Connection, thread_id: &str) -> LedgerResult<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM workroom_threads WHERE id = ?1)",
        [thread_id],
        |row| row.get(0),
    )
    .map_err(Into::into)
}

fn branch_belongs_to_thread(
    conn: &rusqlite::Connection,
    branch_id: &str,
    thread_id: &str,
) -> LedgerResult<bool> {
    conn.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM thread_branches WHERE id = ?1 AND thread_id = ?2
        )",
        rusqlite::params![branch_id, thread_id],
        |row| row.get(0),
    )
    .map_err(Into::into)
}

fn run_belongs_to_thread(
    conn: &rusqlite::Connection,
    run_id: &str,
    thread_id: &str,
) -> LedgerResult<bool> {
    conn.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM thread_runs WHERE id = ?1 AND thread_id = ?2
        )",
        rusqlite::params![run_id, thread_id],
        |row| row.get(0),
    )
    .map_err(Into::into)
}

fn first_message_id(conn: &rusqlite::Connection, thread_id: &str) -> LedgerResult<Option<String>> {
    conn.query_row(
        "SELECT id
         FROM thread_messages
         WHERE thread_id = ?1 AND parent_message_id IS NULL
         ORDER BY created_at ASC, id ASC
         LIMIT 1",
        [thread_id],
        |row| row.get(0),
    )
    .optional()
    .map_err(Into::into)
}

fn canonical_payload_json(payload: &Value) -> LedgerResult<String> {
    serde_json::to_string(payload).map_err(Into::into)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn deterministic_event_id(table: &str, id: &str, kind: &str) -> String {
    format!("backfill_{table}_{}_{}", stable_id_component(id), kind)
}

fn stable_id_component(value: &str) -> String {
    value
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                ch
            } else {
                '_'
            }
        })
        .collect::<String>()
}

fn clean_required(value: &str, field: &str) -> LedgerResult<String> {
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

fn parse_json_text(row: &Row<'_>, index: usize) -> rusqlite::Result<Value> {
    let value: String = row.get(index)?;
    serde_json::from_str(&value)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))
}

fn parse_datetime(value: &str) -> rusqlite::Result<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))
}

fn payload_datetime(payload: &Value, key: &str) -> Option<DateTime<Utc>> {
    payload
        .get(key)
        .and_then(Value::as_str)
        .and_then(|value| DateTime::parse_from_rfc3339(value).ok())
        .map(|dt| dt.with_timezone(&Utc))
}

fn payload_string(payload: &Value, key: &str) -> Option<String> {
    payload.get(key).and_then(Value::as_str).map(str::to_string)
}

fn actor_for_payload_role(payload: &Value) -> LedgerActor {
    match payload.get("role").and_then(Value::as_str) {
        Some("user") => LedgerActor::User,
        Some("assistant") => LedgerActor::Assistant,
        Some("tool") => LedgerActor::Tool,
        Some("system") => LedgerActor::System,
        _ => LedgerActor::Agent,
    }
}

pub(crate) fn run_activity_ledger_type(event_type: &str) -> LedgerEventType {
    match event_type {
        "tool_call" | "file_read" | "file_write" | "search" | "web_research" | "url_fetch"
        | "terminal" => LedgerEventType::ToolCallStarted,
        "tool_result" => LedgerEventType::ToolResultAppended,
        "context_compaction" => LedgerEventType::CompactionCreated,
        "error" => LedgerEventType::ErrorObserved,
        "model_turn" | "model_request" => LedgerEventType::RunModelRequestStarted,
        "model_usage" => LedgerEventType::RunUsageRecorded,
        "approval_requested" => LedgerEventType::ApprovalRequested,
        "approval_resolved" => LedgerEventType::ApprovalResolved,
        _ => LedgerEventType::Custom(format!("run_event.{event_type}")),
    }
}
