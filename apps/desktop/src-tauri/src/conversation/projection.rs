/// Apply ONE ledger event to the projection.
///
/// Extracted from the rebuild loop so a single append can update the
/// projection in place. Rebuilding replays every event a thread has ever
/// had; doing that after each append made the cost quadratic over a
/// thread's life, under the database lock.
fn apply_event_to_projection(
    conn: &rusqlite::Connection,
    event: &ledger::LedgerEvent,
    report: &mut ProjectionRebuildReport,
) -> ProjectionResult<()> {
    let thread_id = event.thread_id.as_str();
    let payload = ProjectionEventPayload::new(event);
    match event.event_type.as_str() {
        "thread.created" | "thread.ensured" => {
            upsert_thread(conn, &payload)?;
        }
        "thread.renamed" => {
            if let Some(title) = payload.string("nextTitle") {
                conn.execute(
                    "UPDATE workroom_threads SET title = ?1, updated_at = ?2 WHERE id = ?3",
                    rusqlite::params![title, payload.timestamp("updatedAt"), thread_id],
                )?;
            }
        }
        "thread.pinned" => {
            conn.execute(
                "UPDATE workroom_threads SET pinned = ?1, updated_at = ?2 WHERE id = ?3",
                rusqlite::params![
                    payload.bool_value("nextPinned") as i64,
                    payload.timestamp("updatedAt"),
                    thread_id
                ],
            )?;
        }
        "thread.sort_order_changed" => {
            if let Some(sort_order) = payload.get("nextSortOrder").and_then(Value::as_f64) {
                conn.execute(
                    "UPDATE workroom_threads SET sort_order = ?1, updated_at = ?2 WHERE id = ?3",
                    rusqlite::params![sort_order, payload.timestamp("updatedAt"), thread_id],
                )?;
            }
        }
        "thread.archived" => {
            let archived_at = payload.timestamp("archivedAt");
            conn.execute(
                "UPDATE workroom_threads SET archived_at = ?1, updated_at = ?1 WHERE id = ?2",
                rusqlite::params![archived_at, thread_id],
            )?;
        }
        "thread.mode_changed" => {
            if let Some(mode) = payload.string("nextMode") {
                conn.execute(
                    "UPDATE workroom_threads SET mode = ?1, updated_at = ?2 WHERE id = ?3",
                    rusqlite::params![mode, payload.timestamp("updatedAt"), thread_id],
                )?;
            }
        }
        "branch.created" => {
            upsert_branch(conn, &payload)?;
            report.branch_count += 1;
        }
        "branch.active_changed" => {
            let branch_id = payload.string("nextBranchId");
            let leaf_id = payload.string("nextLeafMessageId");
            conn.execute(
                "UPDATE workroom_threads
                     SET active_branch_id = ?1, active_leaf_message_id = ?2, updated_at = ?3
                     WHERE id = ?4",
                rusqlite::params![
                    branch_id,
                    leaf_id,
                    payload.timestamp("updatedAt"),
                    thread_id
                ],
            )?;
            if let Some(branch_id) = payload.string("nextBranchId") {
                conn.execute(
                    "UPDATE thread_branches
                         SET active_leaf_message_id = ?1, updated_at = ?2
                         WHERE id = ?3",
                    rusqlite::params![
                        payload.string("nextLeafMessageId"),
                        payload.timestamp("updatedAt"),
                        branch_id
                    ],
                )?;
            }
        }
        "branch.summary_created" => {
            apply_branch_summary(conn, &payload)?;
        }
        "message.appended" => {
            upsert_message(conn, &payload)?;
            report.message_count += 1;
        }
        "message.part_delta" | "message.completed" | "message.failed" | "message.redacted" => {
            apply_message_lifecycle(conn, event.event_type.as_str(), &payload)?;
        }
        "run.started" => {
            upsert_run(conn, &payload)?;
            report.run_count += 1;
        }
        "run.artifact_outputs_selected" => {
            let paths: Vec<String> = serde_json::from_value(
                payload
                    .get("paths")
                    .cloned()
                    .ok_or("Output selection missing paths")?,
            )?;
            let changed = conn.execute(
                "UPDATE thread_runs SET metadata_json = json_set(
                    CASE WHEN json_type(metadata_json) = 'object' THEN metadata_json ELSE '{}' END,
                    '$.finalArtifactPaths', json(?1)) WHERE id = ?2",
                rusqlite::params![serde_json::to_string(&paths)?, payload.required_run_id()?],
            )?;
            if changed != 1 {
                return Err(
                    "Conversation run not found; output selection could not be projected.".into(),
                );
            }
        }
        // Absence, not `[]`, is "no selection": readers fall back to every
        // file the run saved. `json_set` to JSON null would still hide them.
        "run.artifact_outputs_cleared" => {
            let changed = conn.execute(
                "UPDATE thread_runs SET metadata_json = CASE
                    WHEN json_type(metadata_json) = 'object'
                    THEN json_remove(metadata_json, '$.finalArtifactPaths')
                    ELSE metadata_json END WHERE id = ?1",
                [payload.required_run_id()?],
            )?;
            if changed != 1 {
                return Err(
                    "Conversation run not found; output selection could not be cleared.".into(),
                );
            }
        }
        "run.finished" | "run.failed" | "run.cancelled" => {
            finish_run(conn, &payload)?;
        }
        "context.snapshot_recorded" => {
            upsert_context_snapshot(conn, &payload)?;
        }
        "output.created" | "output.delta" | "output.finalized" => {
            if payload.string("outputId").is_some() {
                upsert_output(conn, &payload)?;
                report.output_count += 1;
            } else if payload.run_event().is_none() {
                return Err("ledger output event missing outputId".into());
            }
        }
        "source_ref.added" => {
            upsert_source_ref(conn, &payload)?;
            report.source_ref_count += 1;
        }
        "citation.added" => {
            upsert_citation(conn, &payload)?;
            report.citation_count += 1;
        }
        _ => {}
    }

    if let Some(run_event) = payload.run_event() {
        upsert_run_event(conn, &run_event)?;
        report.run_event_count += 1;
    }
    if payload.string("toolCallId").is_some() {
        upsert_tool_call(conn, &payload)?;
        report.tool_call_count += 1;
    }
    Ok(())
}

impl ProjectionRebuildReport {
    fn empty(thread_id: &str) -> Self {
        Self {
            thread_id: thread_id.to_string(),
            event_count: 0,
            branch_count: 0,
            message_count: 0,
            run_count: 0,
            run_event_count: 0,
            tool_call_count: 0,
            output_count: 0,
            source_ref_count: 0,
            citation_count: 0,
        }
    }
}

/// Apply the events appended since the projection was last stamped, without
/// replaying the thread's whole history.
///
/// Returns false when the projection is too far behind (or has never been
/// built) and a full rebuild is required.
pub fn advance_thread_projection_conn(
    conn: &rusqlite::Connection,
    thread_id: &str,
    applied_sequence: Option<i64>,
) -> ProjectionResult<bool> {
    let Some(applied_sequence) = applied_sequence else {
        return Ok(false);
    };
    let events = ledger::list_thread_ledger_events_after_conn(conn, thread_id, applied_sequence)?;
    if events.is_empty() {
        return Ok(true);
    }
    let mut report = ProjectionRebuildReport {
        thread_id: thread_id.to_string(),
        event_count: events.len(),
        ..ProjectionRebuildReport::empty(thread_id)
    };
    ledger::with_conversation_savepoint(conn, || {
        for event in &events {
            apply_event_to_projection(conn, event, &mut report)?;
        }
        stamp_projection(
            conn,
            thread_id,
            events.last().map(|event| event.sequence).unwrap_or(0),
        )?;
        Ok(())
    })?;
    Ok(true)
}

/// Record how far the projection has been applied.
///
/// Must be the LAST write of any projection update: migration 67's triggers
/// delete this row on any write to the ledger or a projected table, so a
/// surviving stamp proves the projection reflects every event up to this
/// sequence.
fn stamp_projection(
    conn: &rusqlite::Connection,
    thread_id: &str,
    sequence: i64,
) -> ProjectionResult<()> {
    conn.execute(
        "INSERT INTO conversation_projection_state (thread_id, last_ledger_sequence)
         VALUES (?1, ?2)
         ON CONFLICT(thread_id) DO UPDATE SET
            last_ledger_sequence = excluded.last_ledger_sequence",
        rusqlite::params![thread_id, sequence],
    )?;
    Ok(())
}

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::error::Error;

use super::ledger;
use super::projection_payload::{ProjectableRunEvent, ProjectionEventPayload};

type ProjectionResult<T> = Result<T, Box<dyn Error + Send + Sync>>;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProjectionRebuildReport {
    pub thread_id: String,
    pub event_count: usize,
    pub branch_count: usize,
    pub message_count: usize,
    pub run_count: usize,
    pub run_event_count: usize,
    pub tool_call_count: usize,
    pub output_count: usize,
    pub source_ref_count: usize,
    pub citation_count: usize,
}

pub fn rebuild_thread_projection_conn(
    conn: &rusqlite::Connection,
    thread_id: &str,
) -> ProjectionResult<ProjectionRebuildReport> {
    let events = ledger::list_thread_ledger_events_conn(conn, thread_id)?;
    ledger::with_conversation_savepoint(conn, || {
        clear_thread_projection(conn, thread_id)?;
        let mut report = ProjectionRebuildReport {
            thread_id: thread_id.to_string(),
            event_count: events.len(),
            branch_count: 0,
            message_count: 0,
            run_count: 0,
            run_event_count: 0,
            tool_call_count: 0,
            output_count: 0,
            source_ref_count: 0,
            citation_count: 0,
        };

        for event in &events {
            apply_event_to_projection(conn, event, &mut report)?;
        }

        stamp_projection(
            conn,
            thread_id,
            events.last().map(|event| event.sequence).unwrap_or(0),
        )?;

        Ok(report)
    })
}

fn clear_thread_projection(conn: &rusqlite::Connection, thread_id: &str) -> ProjectionResult<()> {
    conn.execute(
        "DELETE FROM citations
         WHERE run_id IN (SELECT id FROM thread_runs WHERE thread_id = ?1)",
        [thread_id],
    )?;
    conn.execute(
        "DELETE FROM tool_calls
         WHERE run_id IN (SELECT id FROM thread_runs WHERE thread_id = ?1)",
        [thread_id],
    )?;
    conn.execute("DELETE FROM run_events WHERE thread_id = ?1", [thread_id])?;
    conn.execute(
        "DELETE FROM thread_context_snapshots WHERE thread_id = ?1",
        [thread_id],
    )?;
    conn.execute(
        "DELETE FROM thread_outputs WHERE thread_id = ?1",
        [thread_id],
    )?;
    conn.execute("DELETE FROM thread_runs WHERE thread_id = ?1", [thread_id])?;
    conn.execute(
        "DELETE FROM thread_messages WHERE thread_id = ?1",
        [thread_id],
    )?;
    conn.execute("DELETE FROM source_refs WHERE thread_id = ?1", [thread_id])?;
    conn.execute(
        "DELETE FROM thread_branches WHERE thread_id = ?1",
        [thread_id],
    )?;
    conn.execute(
        "UPDATE workroom_threads
         SET active_branch_id = NULL, active_leaf_message_id = NULL, last_run_id = NULL
         WHERE id = ?1",
        [thread_id],
    )?;
    Ok(())
}

fn upsert_thread(
    conn: &rusqlite::Connection,
    payload: &ProjectionEventPayload<'_>,
) -> ProjectionResult<()> {
    let thread_id = payload.thread_id();
    let project_id = resolve_project_id(conn, payload)?;
    let created_at = payload.timestamp("createdAt");
    let updated_at = payload
        .string("updatedAt")
        .unwrap_or_else(|| created_at.clone());
    conn.execute(
        "INSERT INTO workroom_threads
         (id, project_id, title, mode, pinned, sort_order, created_at, updated_at, archived_at,
          active_branch_id, active_leaf_message_id, last_run_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
         ON CONFLICT(id) DO UPDATE SET
            project_id = excluded.project_id,
            title = excluded.title,
            mode = excluded.mode,
            pinned = excluded.pinned,
            sort_order = excluded.sort_order,
            created_at = excluded.created_at,
            updated_at = excluded.updated_at,
            archived_at = excluded.archived_at,
            active_branch_id = excluded.active_branch_id,
            active_leaf_message_id = excluded.active_leaf_message_id,
            last_run_id = excluded.last_run_id",
        rusqlite::params![
            thread_id,
            project_id,
            payload
                .string("title")
                .unwrap_or_else(|| "New thread".to_string()),
            payload.string("mode").unwrap_or_else(|| "work".to_string()),
            payload.bool_value("pinned") as i64,
            payload
                .get("sortOrder")
                .and_then(Value::as_f64)
                .unwrap_or(0.0),
            created_at,
            updated_at,
            payload.string("archivedAt"),
            payload.string("activeBranchId"),
            payload.string("activeLeafMessageId"),
            payload.string("lastRunId"),
        ],
    )?;
    Ok(())
}

fn upsert_branch(
    conn: &rusqlite::Connection,
    payload: &ProjectionEventPayload<'_>,
) -> ProjectionResult<()> {
    let branch_id = payload.required_branch_id()?;
    let thread_id = payload.thread_id();
    let created_at = payload.timestamp("createdAt");
    let updated_at = payload
        .string("updatedAt")
        .unwrap_or_else(|| created_at.clone());
    conn.execute(
        "INSERT INTO thread_branches
         (id, thread_id, parent_branch_id, root_message_id, forked_from_message_id,
          active_leaf_message_id, title, status, created_at, updated_at, archived_at, metadata_json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
         ON CONFLICT(id) DO UPDATE SET
            parent_branch_id = excluded.parent_branch_id,
            root_message_id = excluded.root_message_id,
            forked_from_message_id = excluded.forked_from_message_id,
            active_leaf_message_id = excluded.active_leaf_message_id,
            title = excluded.title,
            status = excluded.status,
            updated_at = excluded.updated_at,
            archived_at = excluded.archived_at,
            metadata_json = excluded.metadata_json",
        rusqlite::params![
            branch_id,
            thread_id,
            payload.string("parentBranchId"),
            payload.string("rootMessageId"),
            payload.string("forkedFromMessageId"),
            payload.string("activeLeafMessageId"),
            payload.string("title"),
            payload
                .string("status")
                .unwrap_or_else(|| "active".to_string()),
            created_at,
            updated_at,
            payload.string("archivedAt"),
            json_text(payload.get("metadata"))?,
        ],
    )?;
    Ok(())
}

fn upsert_message(
    conn: &rusqlite::Connection,
    payload: &ProjectionEventPayload<'_>,
) -> ProjectionResult<()> {
    let created_at = payload.timestamp("createdAt");
    let message_id = payload.required("messageId")?;
    let thread_id = payload.thread_id();
    let project_id = resolve_project_id(conn, payload)?;
    let branch_id = payload.branch_id();
    conn.execute(
        "INSERT INTO thread_messages
         (id, thread_id, project_id, branch_id, parent_message_id, role, mode, content,
          content_format, status, source, created_at, run_id, retry_of_message_id, metadata_json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
         ON CONFLICT(id) DO UPDATE SET
            branch_id = excluded.branch_id,
            parent_message_id = excluded.parent_message_id,
            role = excluded.role,
            mode = excluded.mode,
            content = excluded.content,
            content_format = excluded.content_format,
            status = excluded.status,
            source = excluded.source,
            run_id = excluded.run_id,
            retry_of_message_id = excluded.retry_of_message_id,
            metadata_json = excluded.metadata_json",
        rusqlite::params![
            message_id,
            thread_id,
            project_id,
            branch_id,
            payload.string("parentMessageId"),
            payload
                .string("role")
                .unwrap_or_else(|| "assistant".to_string()),
            payload.string("mode").unwrap_or_else(|| "work".to_string()),
            payload.string("content").unwrap_or_default(),
            payload
                .string("contentFormat")
                .unwrap_or_else(|| "markdown".to_string()),
            payload
                .string("status")
                .unwrap_or_else(|| "complete".to_string()),
            payload
                .string("source")
                .unwrap_or_else(|| "agent".to_string()),
            created_at,
            payload.run_id(),
            payload.string("retryOfMessageId"),
            json_text(payload.get("metadata"))?,
        ],
    )?;
    conn.execute(
        "UPDATE workroom_threads
         SET active_branch_id = ?1, active_leaf_message_id = ?2, updated_at = ?3
        WHERE id = ?4",
        rusqlite::params![
            payload.branch_id(),
            payload.required("messageId")?,
            created_at,
            payload.thread_id()
        ],
    )?;
    conn.execute(
        "UPDATE thread_branches
         SET active_leaf_message_id = ?1,
             root_message_id = COALESCE(root_message_id, ?1),
             updated_at = ?2
        WHERE id = ?3",
        rusqlite::params![
            payload.required("messageId")?,
            created_at,
            payload.branch_id(),
        ],
    )?;
    Ok(())
}

fn apply_message_lifecycle(
    conn: &rusqlite::Connection,
    event_type: &str,
    payload: &ProjectionEventPayload<'_>,
) -> ProjectionResult<()> {
    let message_id = payload.required("messageId")?;
    match event_type {
        "message.part_delta" => {
            if let Some(delta) = payload.string("contentDelta") {
                conn.execute(
                    "UPDATE thread_messages
                     SET content = content || ?1,
                         status = COALESCE(?2, status)
                     WHERE id = ?3",
                    rusqlite::params![delta, payload.string("status"), message_id],
                )?;
            }
        }
        "message.completed" | "message.failed" => {
            let metadata_json = payload
                .get("metadata")
                .map(|metadata| json_text(Some(metadata)))
                .transpose()?;
            conn.execute(
                "UPDATE thread_messages
                 SET content = COALESCE(?1, content),
                     status = COALESCE(?2, status),
                     metadata_json = COALESCE(?3, metadata_json)
                 WHERE id = ?4",
                rusqlite::params![
                    payload.string("content"),
                    payload.string("status"),
                    metadata_json,
                    message_id
                ],
            )?;
        }
        "message.redacted" => {}
        _ => {}
    }
    Ok(())
}

fn apply_branch_summary(
    conn: &rusqlite::Connection,
    payload: &ProjectionEventPayload<'_>,
) -> ProjectionResult<()> {
    let branch_id = payload.required_branch_id()?;
    conn.execute(
        "UPDATE thread_branches
         SET title = COALESCE(?1, title),
             metadata_json = ?2,
             updated_at = ?3
        WHERE id = ?4",
        rusqlite::params![
            payload.string("title"),
            json_text(payload.get("metadata"))?,
            payload.timestamp("createdAt"),
            branch_id,
        ],
    )?;
    Ok(())
}

fn upsert_run(
    conn: &rusqlite::Connection,
    payload: &ProjectionEventPayload<'_>,
) -> ProjectionResult<()> {
    let run_id = payload.required_run_id()?;
    let thread_id = payload.thread_id();
    let project_id = resolve_project_id(conn, payload)?;
    let started_at = payload.timestamp("startedAt");
    conn.execute(
        "INSERT INTO thread_runs
         (id, thread_id, project_id, branch_id, user_message_id, assistant_message_id, mode,
          provider, model, status, started_at, finished_at, duration_ms, error_code,
          error_message, retry_of_run_id, context_snapshot_id, metadata_json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
         ON CONFLICT(id) DO UPDATE SET
            branch_id = excluded.branch_id,
            assistant_message_id = excluded.assistant_message_id,
            status = excluded.status,
            finished_at = excluded.finished_at,
            duration_ms = excluded.duration_ms,
            error_code = excluded.error_code,
            error_message = excluded.error_message,
            retry_of_run_id = excluded.retry_of_run_id,
            context_snapshot_id = excluded.context_snapshot_id,
            metadata_json = excluded.metadata_json",
        rusqlite::params![
            run_id,
            thread_id,
            project_id,
            payload.branch_id(),
            payload.required("userMessageId")?,
            payload.string("assistantMessageId"),
            payload.string("mode").unwrap_or_else(|| "work".to_string()),
            payload.string("provider"),
            payload.string("model"),
            payload
                .string("status")
                .unwrap_or_else(|| "running".to_string()),
            started_at,
            payload.string("finishedAt"),
            payload.get("durationMs").and_then(Value::as_i64),
            payload.string("errorCode"),
            payload.string("errorMessage"),
            payload.string("retryOfRunId"),
            payload.string("contextSnapshotId"),
            json_text(payload.get("metadata"))?,
        ],
    )?;
    conn.execute(
        "UPDATE workroom_threads SET last_run_id = ?1, updated_at = ?2 WHERE id = ?3",
        rusqlite::params![
            payload.required_run_id()?,
            payload.timestamp("startedAt"),
            payload.thread_id()
        ],
    )?;
    Ok(())
}

fn finish_run(
    conn: &rusqlite::Connection,
    payload: &ProjectionEventPayload<'_>,
) -> ProjectionResult<()> {
    let finished_at = payload.timestamp("finishedAt");
    conn.execute(
        "UPDATE thread_runs
         SET status = ?1,
             assistant_message_id = COALESCE(?2, assistant_message_id),
             finished_at = ?3,
             duration_ms = ?4,
             error_code = ?5,
             error_message = ?6
        WHERE id = ?7",
        rusqlite::params![
            payload
                .string("status")
                .unwrap_or_else(|| "complete".to_string()),
            payload.string("assistantMessageId"),
            finished_at,
            payload.get("durationMs").and_then(Value::as_i64),
            payload.string("errorCode"),
            payload.string("errorMessage"),
            payload.required_run_id()?,
        ],
    )?;
    Ok(())
}

fn upsert_run_event(
    conn: &rusqlite::Connection,
    event: &ProjectableRunEvent,
) -> ProjectionResult<()> {
    conn.execute(
        "INSERT INTO run_events
         (id, run_id, thread_id, branch_id, sequence, event_type, summary, detail_json,
          group_id, parent_event_id, started_at, finished_at, status)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
         ON CONFLICT(id) DO UPDATE SET
            branch_id = excluded.branch_id,
            sequence = excluded.sequence,
            event_type = excluded.event_type,
            summary = excluded.summary,
            detail_json = excluded.detail_json,
            group_id = excluded.group_id,
            parent_event_id = excluded.parent_event_id,
            finished_at = excluded.finished_at,
            status = excluded.status",
        rusqlite::params![
            event.id,
            event.run_id,
            event.thread_id,
            event.branch_id,
            event.sequence,
            event.event_type,
            event.summary,
            json_text(Some(&event.detail))?,
            event.group_id,
            event.parent_event_id,
            event.started_at,
            event.finished_at,
            event.status,
        ],
    )?;
    Ok(())
}

fn upsert_context_snapshot(
    conn: &rusqlite::Connection,
    payload: &ProjectionEventPayload<'_>,
) -> ProjectionResult<()> {
    let created_at = payload.timestamp("createdAt");
    conn.execute(
        "INSERT INTO thread_context_snapshots
         (id, thread_id, branch_id, run_id, created_at, strategy, token_budget, messages_json,
          sources_json, omitted_json, summary)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT(id) DO UPDATE SET
            branch_id = excluded.branch_id,
            strategy = excluded.strategy,
            token_budget = excluded.token_budget,
            messages_json = excluded.messages_json,
            sources_json = excluded.sources_json,
            omitted_json = excluded.omitted_json,
            summary = excluded.summary",
        rusqlite::params![
            payload.required("snapshotId")?,
            payload.thread_id(),
            payload.branch_id(),
            payload.required_run_id()?,
            created_at,
            payload
                .string("strategy")
                .unwrap_or_else(|| "active_branch_recent_messages_v1".to_string()),
            payload.get("tokenBudget").and_then(Value::as_i64),
            json_text(payload.get("messages"))?,
            json_text(payload.get("sources"))?,
            json_text(payload.get("omitted"))?,
            payload.string("summary"),
        ],
    )?;
    conn.execute(
        "UPDATE thread_runs SET context_snapshot_id = ?1 WHERE id = ?2",
        rusqlite::params![payload.required("snapshotId")?, payload.required_run_id()?],
    )?;
    Ok(())
}

fn upsert_tool_call(
    conn: &rusqlite::Connection,
    payload: &ProjectionEventPayload<'_>,
) -> ProjectionResult<()> {
    // One tool call is projected several times under the same id as its
    // lifecycle events arrive (prepared → started → finished). The finish
    // events don't know the tool's input — the agent loop only hands them
    // the output — so they carry `input: null` (pre-fix ledgers: `{}`).
    // Either shape must not overwrite the full input recorded by the
    // prepare/start phase: a NULL bind plus COALESCE keeps the earlier
    // value, and treating `{}` like NULL lets replays of old ledgers
    // restore the real input their prepare events still carry.
    let input_json = match payload.get("input") {
        Some(value) if !value.is_null() && value.as_object().is_none_or(|map| !map.is_empty()) => {
            Some(json_text(Some(value))?)
        }
        _ => None,
    };
    // Every lifecycle phase has its own event timestamp. Preserve the
    // earliest call start and first execution finish instead of replacing
    // them with the later result-publication time (which yielded negative
    // durations). This also repairs the times when old ledgers are replayed.
    conn.execute(
        "INSERT INTO tool_calls
         (id, run_id, event_id, tool_name, status, input_summary, input_json,
          output_summary, output_json, started_at, finished_at)
         VALUES (?1, ?2, ?3, ?4, ?5, COALESCE(?6, ''), COALESCE(?7, '{}'), ?8, ?9, ?10, ?11)
         ON CONFLICT(id) DO UPDATE SET
            event_id = excluded.event_id,
            tool_name = excluded.tool_name,
            status = excluded.status,
            input_summary = COALESCE(?6, tool_calls.input_summary),
            input_json = COALESCE(?7, tool_calls.input_json),
            output_summary = excluded.output_summary,
            output_json = excluded.output_json,
            started_at = CASE WHEN julianday(excluded.started_at) < julianday(tool_calls.started_at)
                              THEN excluded.started_at ELSE tool_calls.started_at END,
            finished_at = COALESCE(tool_calls.finished_at, excluded.finished_at)",
        rusqlite::params![
            payload.required("toolCallId")?,
            payload.required_run_id()?,
            payload.required("eventId")?,
            payload
                .string("toolName")
                .unwrap_or_else(|| "tool".to_string()),
            payload
                .string("status")
                .unwrap_or_else(|| "complete".to_string()),
            payload.string("inputSummary"),
            input_json,
            payload.string("outputSummary"),
            payload
                .get("output")
                .map(|value| json_text(Some(value)))
                .transpose()?,
            payload.timestamp("startedAt"),
            payload.string("finishedAt"),
        ],
    )?;
    Ok(())
}

fn upsert_output(
    conn: &rusqlite::Connection,
    payload: &ProjectionEventPayload<'_>,
) -> ProjectionResult<()> {
    let created_at = payload.timestamp("createdAt");
    let updated_at = payload
        .string("updatedAt")
        .unwrap_or_else(|| created_at.clone());
    conn.execute(
        "INSERT INTO thread_outputs
         (id, thread_id, branch_id, run_id, kind, title, status, path, content_json, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT(id) DO UPDATE SET
            branch_id = excluded.branch_id,
            run_id = excluded.run_id,
            kind = excluded.kind,
            title = excluded.title,
            status = excluded.status,
            path = excluded.path,
            content_json = excluded.content_json,
            updated_at = excluded.updated_at",
        rusqlite::params![
            payload.required("outputId")?,
            payload.thread_id(),
            payload.branch_id(),
            payload.run_id(),
            payload.string("kind").unwrap_or_else(|| "output".to_string()),
            payload.string("title").unwrap_or_else(|| "Output".to_string()),
            payload.string("status").unwrap_or_else(|| "ready".to_string()),
            payload.string("path"),
            json_text(payload.get("content"))?,
            created_at,
            updated_at,
        ],
    )?;
    Ok(())
}

fn upsert_source_ref(
    conn: &rusqlite::Connection,
    payload: &ProjectionEventPayload<'_>,
) -> ProjectionResult<()> {
    let project_id = resolve_project_id(conn, payload)?;
    conn.execute(
        "INSERT INTO source_refs
         (id, project_id, thread_id, source_type, title, uri, trusted_state, metadata_json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(id) DO UPDATE SET
            project_id = excluded.project_id,
            thread_id = excluded.thread_id,
            source_type = excluded.source_type,
            title = excluded.title,
            uri = excluded.uri,
            trusted_state = excluded.trusted_state,
            metadata_json = excluded.metadata_json",
        rusqlite::params![
            payload.required("sourceRefId")?,
            project_id,
            payload.thread_id(),
            payload
                .string("sourceType")
                .unwrap_or_else(|| "knowledge".to_string()),
            payload
                .string("title")
                .unwrap_or_else(|| "Source".to_string()),
            payload.string("uri").unwrap_or_default(),
            payload
                .string("trustedState")
                .unwrap_or_else(|| "unknown".to_string()),
            json_text(payload.get("metadata"))?,
        ],
    )?;
    Ok(())
}

fn upsert_citation(
    conn: &rusqlite::Connection,
    payload: &ProjectionEventPayload<'_>,
) -> ProjectionResult<()> {
    conn.execute(
        "INSERT INTO citations
         (id, run_id, branch_id, assistant_message_id, source_ref_id, display_number, quote,
          location_label, source_offset_start, source_offset_end, metadata_json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT(id) DO UPDATE SET
            branch_id = excluded.branch_id,
            assistant_message_id = excluded.assistant_message_id,
            source_ref_id = excluded.source_ref_id,
            display_number = excluded.display_number,
            quote = excluded.quote,
            location_label = excluded.location_label,
            source_offset_start = excluded.source_offset_start,
            source_offset_end = excluded.source_offset_end,
            metadata_json = excluded.metadata_json",
        rusqlite::params![
            payload.required("citationId")?,
            payload.required_run_id()?,
            payload.branch_id(),
            payload.required("assistantMessageId")?,
            payload.required("sourceRefId")?,
            payload
                .get("displayNumber")
                .and_then(Value::as_i64)
                .unwrap_or(1),
            payload.string("quote").unwrap_or_default(),
            payload.string("locationLabel"),
            payload.get("sourceOffsetStart").and_then(Value::as_i64),
            payload.get("sourceOffsetEnd").and_then(Value::as_i64),
            json_text(payload.get("metadata"))?,
        ],
    )?;
    Ok(())
}

/// Resolve a payload's `projectId` against live `projects` rows.
///
/// Ledger payloads are immutable, so a payload keeps naming a project even
/// after that project is deleted. The projected tables reference
/// `projects(id)` with `ON DELETE SET NULL`, which already cleared the live
/// rows to NULL on deletion. The rebuild must reproduce that: write NULL
/// when the referenced project no longer exists, or the deferred foreign key
/// check fails the whole rebuild savepoint (seen in the field for threads
/// whose project was deleted after their events were written).
fn resolve_project_id(
    conn: &rusqlite::Connection,
    payload: &ProjectionEventPayload<'_>,
) -> ProjectionResult<Option<String>> {
    let Some(project_id) = payload.string("projectId") else {
        return Ok(None);
    };
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM projects WHERE id = ?1)",
        [&project_id],
        |row| row.get(0),
    )?;
    Ok(exists.then_some(project_id))
}

fn json_text(value: Option<&Value>) -> ProjectionResult<String> {
    serde_json::to_string(value.unwrap_or(&Value::Object(Default::default()))).map_err(Into::into)
}
