use serde::{Deserialize, Serialize};

use crate::gr::ingestion::GrIngestEvent;

use super::db;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrIngestionJobRecord {
    pub job_id: String,
    pub project_id: String,
    pub status: String,
    pub progress: f32,
    pub message: String,
    pub event: GrIngestEvent,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Record a job's latest event. The stored event names its source but never
/// carries the source's text: `gr_sources` owns that, so deleting a source
/// deletes its text, and the job list the webview loads at launch stays
/// small.
pub fn upsert_event(event: &GrIngestEvent) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut stored = event.clone();
    if let Some(source) = stored.source.as_mut() {
        source.content.clear();
    }
    let event_json = serde_json::to_string(&stored)?;
    let now = chrono::Utc::now().timestamp();
    db::with_db(|conn| {
        conn.execute(
            "INSERT INTO gr_ingestion_jobs
             (job_id, project_id, status, progress, message, event_json, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(job_id) DO UPDATE SET
                project_id = excluded.project_id,
                status = excluded.status,
                progress = excluded.progress,
                message = excluded.message,
                event_json = excluded.event_json,
                updated_at = excluded.updated_at",
            rusqlite::params![
                event.job_id,
                event.project_id,
                event.status,
                event.progress,
                event.message,
                event_json,
                now,
                now,
            ],
        )?;
        Ok(())
    })
}

/// The ingestion job that produced `source_id`, if any. The ToolGate's
/// run→source bookkeeping resolves removal selectors through this: a
/// `gr_sources` remove naming a source whose job the SAME run queued
/// needs no second approval (the add already passed the source policy
/// and, in ask mode, its own approval). Source ids are UUIDs, so no
/// project scoping is needed.
pub fn job_id_for_source(
    source_id: &str,
) -> Result<Option<String>, Box<dyn std::error::Error + Send + Sync>> {
    use rusqlite::OptionalExtension;
    db::with_db(|conn| {
        Ok(conn
            .query_row(
                "SELECT job_id FROM gr_ingestion_jobs
                 WHERE json_extract(event_json, '$.sourceId') = ?1
                 ORDER BY updated_at DESC LIMIT 1",
                rusqlite::params![source_id],
                |row| row.get(0),
            )
            .optional()?)
    })
}

/// Delete the jobs that produced `source_id`. Runs inside the transaction
/// that deletes the source.
pub(crate) fn delete_for_source_conn(
    conn: &rusqlite::Connection,
    source_id: &str,
) -> rusqlite::Result<usize> {
    conn.execute(
        "DELETE FROM gr_ingestion_jobs WHERE json_extract(event_json, '$.sourceId') = ?1",
        [source_id],
    )
}

/// Startup repair, run before anything reads a source or a job. Only one
/// GlassWork runs at a time, so nothing is ingesting yet:
///
/// - a source still `indexing` and a job still `queued` or `running` were
///   cut off by a quit; both read as failed instead of spinning for good;
/// - a stored event drops any source text an older build kept in it;
/// - a job whose project is gone, or whose finished source is gone, goes.
pub(crate) fn sweep_conn(conn: &rusqlite::Connection) -> rusqlite::Result<usize> {
    const INTERRUPTED: &str =
        "Indexing was interrupted when GlassWork closed. Add the source again.";
    let now = chrono::Utc::now();
    let mut changed = conn.execute(
        "UPDATE gr_sources SET status = 'failed', summary = ?1, updated_at = ?2
         WHERE status = 'indexing'",
        rusqlite::params![INTERRUPTED, now.to_rfc3339()],
    )?;
    changed += conn.execute(
        "UPDATE gr_ingestion_jobs
         SET status = 'failed', message = ?1, updated_at = ?2,
             event_json = json_set(event_json,
                 '$.status', 'failed', '$.message', ?1, '$.errorCode', 'interrupted')
         WHERE status IN ('queued', 'running')",
        rusqlite::params![INTERRUPTED, now.timestamp()],
    )?;
    changed += conn.execute(
        "UPDATE gr_ingestion_jobs
         SET event_json = json_set(event_json, '$.source.content', '')
         WHERE COALESCE(json_extract(event_json, '$.source.content'), '') <> ''",
        [],
    )?;
    changed += conn.execute(
        "DELETE FROM gr_ingestion_jobs
         WHERE project_id NOT IN (SELECT id FROM projects)
            OR (status = 'completed'
                AND json_extract(event_json, '$.sourceId') IS NOT NULL
                AND json_extract(event_json, '$.sourceId') NOT IN (SELECT id FROM gr_sources))",
        [],
    )?;
    Ok(changed)
}

pub fn list_recent(
    project_id: Option<&str>,
    limit: usize,
) -> Result<Vec<GrIngestionJobRecord>, Box<dyn std::error::Error + Send + Sync>> {
    db::with_db(|conn| {
        let limit = limit.min(200) as i64;
        let mut records = Vec::new();
        if let Some(project_id) = project_id {
            let mut stmt = conn.prepare(
                "SELECT job_id, project_id, status, progress, message, event_json, created_at, updated_at
                 FROM gr_ingestion_jobs
                 WHERE project_id = ?
                 ORDER BY updated_at DESC
                 LIMIT ?",
            )?;
            let rows = stmt.query_map(rusqlite::params![project_id, limit], row_to_record)?;
            for row in rows {
                records.push(row?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT job_id, project_id, status, progress, message, event_json, created_at, updated_at
                 FROM gr_ingestion_jobs
                 ORDER BY updated_at DESC
                 LIMIT ?",
            )?;
            let rows = stmt.query_map([limit], row_to_record)?;
            for row in rows {
                records.push(row?);
            }
        }
        Ok(records)
    })
}

fn row_to_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<GrIngestionJobRecord> {
    let event_json: String = row.get(5)?;
    let event = serde_json::from_str(&event_json).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(5, rusqlite::types::Type::Text, Box::new(error))
    })?;
    Ok(GrIngestionJobRecord {
        job_id: row.get(0)?,
        project_id: row.get(1)?,
        status: row.get(2)?,
        progress: row.get::<_, f64>(3)? as f32,
        message: row.get(4)?,
        event,
        created_at: row.get(6)?,
        updated_at: row.get(7)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connection() -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        db::run_migrations(&conn).unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON").unwrap();
        conn.execute(
            "INSERT INTO projects (id, name, working_directory, created_at, last_activity_at)
             VALUES ('p', 'P', '/tmp/p', '2026-01-01', '2026-01-01')",
            [],
        )
        .unwrap();
        conn
    }

    fn source(conn: &rusqlite::Connection, id: &str, status: &str) {
        conn.execute(
            "INSERT INTO gr_sources
             (id, project_id, source_type, title, locator, content, summary, status, created_at, updated_at)
             VALUES (?1, 'p', 'note', 'T', 'manual:text', 'SECRET TEXT', '', ?2, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
            [id, status],
        )
        .unwrap();
    }

    fn job(conn: &rusqlite::Connection, id: &str, project: &str, status: &str, source_id: &str) {
        let event = serde_json::json!({
            "jobId": id, "projectId": project, "status": status, "progress": 0.5,
            "message": "", "sourceId": source_id, "canRetry": false,
            "source": { "id": source_id, "content": "SECRET TEXT" },
        });
        conn.execute(
            "INSERT INTO gr_ingestion_jobs
             (job_id, project_id, status, progress, message, event_json, created_at, updated_at)
             VALUES (?1, ?2, ?3, 0.5, '', ?4, 0, 0)",
            rusqlite::params![id, project, status, event.to_string()],
        )
        .unwrap();
    }

    fn column(conn: &rusqlite::Connection, sql: &str) -> Vec<String> {
        let mut statement = conn.prepare(sql).unwrap();
        let rows = statement.query_map([], |row| row.get(0)).unwrap();
        rows.map(Result::unwrap).collect()
    }

    #[test]
    fn startup_fails_interrupted_work_and_drops_text_and_orphans() {
        let conn = connection();
        source(&conn, "stuck", "indexing");
        source(&conn, "kept", "indexed");
        job(&conn, "running-job", "p", "running", "stuck");
        job(&conn, "kept-job", "p", "completed", "kept");
        job(&conn, "source-gone", "p", "completed", "deleted-source");
        job(&conn, "project-gone", "deleted-project", "failed", "x");

        sweep_conn(&conn).unwrap();

        assert_eq!(
            column(&conn, "SELECT status FROM gr_sources ORDER BY id"),
            ["indexed", "failed"]
        );
        assert_eq!(
            column(
                &conn,
                "SELECT job_id || ':' || status FROM gr_ingestion_jobs ORDER BY job_id"
            ),
            ["kept-job:completed", "running-job:failed"]
        );
        assert_eq!(
            column(
                &conn,
                "SELECT json_extract(event_json, '$.status') FROM gr_ingestion_jobs WHERE job_id = 'running-job'"
            ),
            ["failed"]
        );
        let stored = column(&conn, "SELECT event_json FROM gr_ingestion_jobs").join("");
        assert!(!stored.contains("SECRET TEXT"), "{stored}");
        // A second start changes nothing.
        assert_eq!(sweep_conn(&conn).unwrap(), 0);
    }

    #[test]
    fn deleting_a_source_deletes_the_jobs_that_made_it() {
        let conn = connection();
        source(&conn, "a", "indexed");
        source(&conn, "b", "indexed");
        job(&conn, "job-a", "p", "completed", "a");
        job(&conn, "job-b", "p", "completed", "b");
        assert_eq!(delete_for_source_conn(&conn, "a").unwrap(), 1);
        assert_eq!(
            column(&conn, "SELECT job_id FROM gr_ingestion_jobs"),
            ["job-b"]
        );
    }
}
