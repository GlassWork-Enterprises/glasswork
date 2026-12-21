//! Opportunistic retention sweep for run-history tables.
//!
//! Execution traces, context-ledger events, trust-audit entries, artifact
//! versions, and legacy SimpleLoop transcripts are append-mostly and would
//! otherwise grow without bound. One sweep per app launch, off the setup
//! path (see `storage::init`), keeps them bounded; every reader of these
//! tables is recent-first with a small limit, so nothing depends on the
//! aged-out rows.
//!
//! Limits are deliberate constants rather than settings: no existing
//! setting fits and none of these tables warrant UI. Deleted pages are
//! reused by SQLite, so no VACUUM.
//!
//! The same launch also sweeps the recorded tool results
//! (`storage::run_results`): files rather than rows, but run history all the
//! same, and their orphan rule needs this connection's `thread_runs`.

use super::db::with_db;
use super::run_results;
use rusqlite::Connection;

/// Rows older than this are dropped from the time-series tables.
const MAX_AGE_DAYS: i64 = 90;
/// Row caps bound growth within the age window. Traces carry large JSON
/// blobs, so their cap is much lower than the small-row event tables.
const EXECUTION_TRACES_MAX_ROWS: i64 = 2_000;
const CONTEXT_LEDGER_MAX_ROWS: i64 = 20_000;
const TRUST_AUDIT_MAX_ROWS: i64 = 20_000;
/// Newest ledger rows kept per recorded artifact file path. The rows are
/// bookkeeping for Run Tree/Workroom; the files themselves stay on disk.
const ARTIFACT_VERSIONS_PER_PATH: i64 = 20;

const SECS_PER_DAY: i64 = 86_400;

/// Run the retention sweep on the global database. Called once per app
/// launch; must never sit on a hot path.
pub fn sweep_run_history() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    with_db(|conn| sweep_at_launch(conn, chrono::Utc::now().timestamp()))
}

/// Everything one launch sweeps. The row sweep and the recorded-results
/// sweep are independent, so both always run and the first error is
/// returned: a row sweep that keeps failing must not leave the recorded
/// tool results to grow without bound.
fn sweep_at_launch(
    conn: &Connection,
    now: i64,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let rows = sweep(conn, now).map(|deleted| {
        if deleted > 0 {
            tracing::info!("Retention sweep removed {deleted} run-history row(s)");
        }
    });
    // Inside the same DB lock on purpose: starting a run needs this lock to
    // insert its `thread_runs` row, so no record can appear between reading
    // the live run ids and removing the orphans.
    let records = match run_results::root() {
        Some(root) => run_results::sweep_with(conn, &root, now).map(|stats| {
            if stats != run_results::SweepStats::default() {
                tracing::info!(
                    "Run-result sweep: {} expired, {} orphaned, {} over the byte cap",
                    stats.expired,
                    stats.orphaned,
                    stats.over_cap
                );
            }
        }),
        None => Ok(()),
    };
    rows.and(records)
}

fn sweep(conn: &Connection, now: i64) -> Result<usize, Box<dyn std::error::Error + Send + Sync>> {
    let cutoff = now - MAX_AGE_DAYS * SECS_PER_DAY;
    let mut deleted = 0;
    deleted += prune_by_age_and_count(
        conn,
        "execution_traces",
        "started_at",
        cutoff,
        EXECUTION_TRACES_MAX_ROWS,
    )?;
    deleted += prune_by_age_and_count(
        conn,
        "context_ledger_events",
        "created_at",
        cutoff,
        CONTEXT_LEDGER_MAX_ROWS,
    )?;
    deleted += prune_by_age_and_count(
        conn,
        "trust_audit",
        "timestamp",
        cutoff,
        TRUST_AUDIT_MAX_ROWS,
    )?;
    deleted += prune_artifact_versions(conn, ARTIFACT_VERSIONS_PER_PATH)?;
    deleted += prune_orphaned_legacy_transcripts(conn)?;
    Ok(deleted)
}

fn prune_by_age_and_count(
    conn: &Connection,
    table: &str,
    time_column: &str,
    cutoff: i64,
    max_rows: i64,
) -> Result<usize, Box<dyn std::error::Error + Send + Sync>> {
    let aged_out = conn.execute(
        &format!("DELETE FROM {table} WHERE {time_column} < ?1"),
        [cutoff],
    )?;
    let over_cap = conn.execute(
        &format!(
            "DELETE FROM {table} WHERE rowid IN (
                 SELECT rowid FROM {table}
                 ORDER BY {time_column} DESC
                 LIMIT -1 OFFSET ?1
             )"
        ),
        [max_rows],
    )?;
    Ok(aged_out + over_cap)
}

/// Keep only the newest ledger rows per recorded file path. Each `_vNN`
/// export is its own path, so this bounds repeated re-recordings of one
/// file (same path, changed content) without touching the version chain.
fn prune_artifact_versions(
    conn: &Connection,
    keep_per_path: i64,
) -> Result<usize, Box<dyn std::error::Error + Send + Sync>> {
    let deleted = conn.execute(
        "DELETE FROM artifact_versions WHERE id IN (
             SELECT id FROM (
                 SELECT id, ROW_NUMBER() OVER (
                     PARTITION BY path ORDER BY created_at DESC, id DESC
                 ) AS recency
                 FROM artifact_versions
             ) WHERE recency > ?1
         )",
        [keep_per_path],
    )?;
    Ok(deleted)
}

/// Drop legacy SimpleLoop transcripts whose owner no longer exists. The
/// `session_id` column holds either a `sessions.id` (legacy entry points)
/// or a `workroom_threads.id` (pre-ledger transcripts imported by thread
/// id), so a row is an orphan only when absent from both.
fn prune_orphaned_legacy_transcripts(
    conn: &Connection,
) -> Result<usize, Box<dyn std::error::Error + Send + Sync>> {
    let deleted = conn.execute(
        "DELETE FROM agent_session_history
         WHERE session_id NOT IN (SELECT id FROM sessions)
           AND session_id NOT IN (SELECT id FROM workroom_threads)",
        [],
    )?;
    Ok(deleted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::db::run_migrations;

    const NOW: i64 = 1_800_000_000;

    fn test_conn() -> Connection {
        let conn = Connection::open_in_memory().expect("open in-memory db");
        run_migrations(&conn).expect("run migrations");
        conn
    }

    fn count(conn: &Connection, table: &str) -> i64 {
        conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .expect("count rows")
    }

    fn seed_session(conn: &Connection, id: &str) {
        conn.execute(
            "INSERT INTO sessions
                 (id, name, session_type, provider_type, provider_model, status,
                  created_at, last_activity_at)
             VALUES (?1, 'n', 'chat', 'p', 'm', '\"idle\"',
                     '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
            [id],
        )
        .expect("insert session");
    }

    fn insert_trace(conn: &Connection, id: &str, started_at: i64) {
        conn.execute(
            "INSERT INTO execution_traces (id, session_id, original_request, trace_json, started_at)
             VALUES (?1, 's1', 'req', '{}', ?2)",
            rusqlite::params![id, started_at],
        )
        .expect("insert trace");
    }

    #[test]
    fn sweep_ages_out_old_time_series_rows() {
        let conn = test_conn();
        seed_session(&conn, "s1");
        let old = NOW - (MAX_AGE_DAYS + 1) * SECS_PER_DAY;
        let recent = NOW - SECS_PER_DAY;

        insert_trace(&conn, "old", old);
        insert_trace(&conn, "recent", recent);
        conn.execute(
            "INSERT INTO context_ledger_events
                 (id, session_id, surface, event_type, summary, payload_json, created_at)
             VALUES ('old', 's1', 'workroom', 'note', '', '{}', ?1),
                    ('recent', 's1', 'workroom', 'note', '', '{}', ?2)",
            [old, recent],
        )
        .expect("insert ledger events");
        conn.execute(
            "INSERT INTO trust_audit (session_id, tool_name, action, decision, timestamp)
             VALUES ('s1', 'bash', 'run', 'allow', ?1), ('s1', 'bash', 'run', 'allow', ?2)",
            [old, recent],
        )
        .expect("insert audit entries");

        sweep(&conn, NOW).expect("sweep");

        assert_eq!(count(&conn, "execution_traces"), 1);
        assert_eq!(count(&conn, "context_ledger_events"), 1);
        assert_eq!(count(&conn, "trust_audit"), 1);
        let kept: String = conn
            .query_row("SELECT id FROM execution_traces", [], |row| row.get(0))
            .expect("kept trace");
        assert_eq!(kept, "recent");
    }

    /// One live and one orphaned record under `<app data>/run_results`.
    /// Returns (live, orphaned).
    fn seed_run_results(
        conn: &Connection,
        app_data_dir: &std::path::Path,
    ) -> (std::path::PathBuf, std::path::PathBuf) {
        // Only the run id matters here; skip seeding the thread and message
        // rows the foreign keys would otherwise demand.
        conn.pragma_update(None, "foreign_keys", "OFF").unwrap();
        conn.execute(
            "INSERT INTO thread_runs (id, thread_id, user_message_id, mode, status, started_at)
             VALUES ('run_live', 't', 'm', 'work', 'completed', '2026-01-01T00:00:00Z')",
            [],
        )
        .expect("insert run");
        let root = app_data_dir.join("run_results");
        let entry = run_results::RunResultEntry::now(0, "call-0", "inspect", true, "payload");
        for run_id in ["run_live", "run_gone"] {
            run_results::append_with(&root, run_id, &entry).expect("append");
        }
        (root.join("run_live.jsonl"), root.join("run_gone.jsonl"))
    }

    /// The launch sweep reaches the recorded tool results through
    /// `run_results::root()` — the wiring, not just the sweep it calls.
    #[test]
    fn launch_sweep_covers_the_recorded_tool_results() {
        let conn = test_conn();
        let dir = tempfile::tempdir().expect("tempdir");
        let _app_data = run_results::test_app_data_dir::set(dir.path());
        let (live, orphan) = seed_run_results(&conn, dir.path());

        sweep_at_launch(&conn, chrono::Utc::now().timestamp()).expect("sweep");

        assert!(live.exists());
        assert!(!orphan.exists(), "a record whose run is gone is swept");
    }

    #[test]
    fn a_failing_row_sweep_still_sweeps_the_recorded_tool_results() {
        let conn = test_conn();
        let dir = tempfile::tempdir().expect("tempdir");
        let _app_data = run_results::test_app_data_dir::set(dir.path());
        let (live, orphan) = seed_run_results(&conn, dir.path());
        conn.execute("DROP TABLE trust_audit", [])
            .expect("drop table");

        let result = sweep_at_launch(&conn, chrono::Utc::now().timestamp());

        assert!(result.is_err(), "the row sweep's error is still reported");
        assert!(live.exists());
        assert!(!orphan.exists());
    }

    #[test]
    fn row_cap_keeps_only_the_newest_rows() {
        let conn = test_conn();
        seed_session(&conn, "s1");
        for i in 0..5 {
            insert_trace(&conn, &format!("t{i}"), NOW - SECS_PER_DAY + i);
        }

        prune_by_age_and_count(&conn, "execution_traces", "started_at", 0, 2)
            .expect("prune to cap");

        assert_eq!(count(&conn, "execution_traces"), 2);
        let oldest_kept: i64 = conn
            .query_row("SELECT MIN(started_at) FROM execution_traces", [], |row| {
                row.get(0)
            })
            .expect("oldest kept");
        assert_eq!(oldest_kept, NOW - SECS_PER_DAY + 3);
    }

    #[test]
    fn artifact_versions_are_capped_per_path() {
        let conn = test_conn();
        for i in 0..5 {
            conn.execute(
                "INSERT INTO artifact_versions
                     (id, surface, artifact_type, version_type, title, path, created_at)
                 VALUES (?1, 'workroom', 'xlsx', 'auto', 'model', '/tmp/model.xlsx', ?2)",
                rusqlite::params![format!("a{i}"), NOW + i],
            )
            .expect("insert version");
        }
        conn.execute(
            "INSERT INTO artifact_versions
                 (id, surface, artifact_type, version_type, title, path, created_at)
             VALUES ('other', 'workroom', 'xlsx', 'auto', 'other', '/tmp/other.xlsx', ?1)",
            [NOW - MAX_AGE_DAYS * SECS_PER_DAY * 4],
        )
        .expect("insert other-path version");

        prune_artifact_versions(&conn, 3).expect("prune versions");

        assert_eq!(count(&conn, "artifact_versions"), 4);
        let oldest_kept: i64 = conn
            .query_row(
                "SELECT MIN(created_at) FROM artifact_versions WHERE path = '/tmp/model.xlsx'",
                [],
                |row| row.get(0),
            )
            .expect("oldest kept");
        // The cap is per path and age-independent: newest 3 for the hot
        // path survive, and the lone (ancient) row on the other path stays.
        assert_eq!(oldest_kept, NOW + 2);
    }

    #[test]
    fn legacy_transcripts_survive_when_a_session_or_thread_owns_them() {
        let conn = test_conn();
        seed_session(&conn, "live-session");
        conn.execute(
            "INSERT INTO workroom_threads
                 (id, title, mode, sort_order, created_at, updated_at)
             VALUES ('live-thread', 't', 'work', 1.0,
                     '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
            [],
        )
        .expect("insert thread");
        for owner in ["live-session", "live-thread", "ghost"] {
            conn.execute(
                "INSERT INTO agent_session_history
                     (session_id, sequence, message_json, created_at)
                 VALUES (?1, 0, '{}', ?2)",
                rusqlite::params![owner, NOW],
            )
            .expect("insert history");
        }

        sweep(&conn, NOW).expect("sweep");

        let owners: Vec<String> = conn
            .prepare("SELECT session_id FROM agent_session_history ORDER BY session_id")
            .expect("prepare")
            .query_map([], |row| row.get(0))
            .expect("query")
            .collect::<Result<_, _>>()
            .expect("collect");
        assert_eq!(owners, ["live-session", "live-thread"]);
    }
}
