//! Routines: recurring agent runs on a cron schedule.
//!
//! A routine is a saved prompt plus a cron expression. The scheduler loop
//! (`crate::routines`) asks this module which routines are due, records a
//! `routine_runs` row for each fire, and advances `next_run_at`. Execution
//! itself happens through the normal Workroom run path so approvals,
//! traces, and outputs stay visible — this module owns only persistence
//! and schedule arithmetic.
//!
//! Cron expressions use the 6-field form the `cron` crate parses
//! (`sec min hour day-of-month month day-of-week`); the UI always writes
//! second = 0. Times are interpreted in the user's local timezone.
//!
//! A routine also stores the Workroom mode it runs in (`ROUTINE_MODES`),
//! so a repository-maintenance routine can run on the coding surface
//! instead of the Work one every routine was hardwired to before.

use super::db::with_db;
use chrono::{DateTime, Local, TimeZone, Utc};
use cron::Schedule;
use serde::{Deserialize, Serialize};
use std::str::FromStr;

/// The Workroom modes a routine may run in.
///
/// Only these two are meaningful for an unattended run: Plan mode produces
/// a plan nobody reads, and Grounded Research launches through its own
/// service, which never sees a routine. `commands::routines` rejects
/// anything else before it reaches this module.
pub const ROUTINE_MODES: [&str; 2] = ["work", "code"];

/// The mode a routine runs in when it does not say — every routine written
/// before migration 74, and the column default that backfilled them.
pub const DEFAULT_ROUTINE_MODE: &str = "work";

/// Every routine SELECT shares this column list, in `routine_from_row`
/// order. One list, one mapper: adding a column cannot shift the indices
/// of one query and leave the others reading the wrong field.
const ROUTINE_COLUMNS: &str =
    "id, name, prompt, mode, project_id, cron_expr, enabled, next_run_at, last_run_at, created_at";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Routine {
    pub id: String,
    pub name: String,
    pub prompt: String,
    /// Workroom mode the fire path launches this routine in; one of
    /// `ROUTINE_MODES`.
    pub mode: String,
    pub project_id: Option<String>,
    pub cron_expr: String,
    pub enabled: bool,
    /// Epoch seconds of the next scheduled fire; None when disabled.
    pub next_run_at: Option<i64>,
    pub last_run_at: Option<i64>,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineRun {
    pub id: String,
    pub routine_id: String,
    pub fired_at: i64,
    /// True when this fire made up for a scheduled time missed while the
    /// app was closed, rather than firing on time.
    pub catch_up: bool,
    /// fired -> started -> completed | failed. `skipped` when the routine's
    /// project no longer exists.
    pub status: String,
    pub detail: Option<String>,
    /// Chat session the run landed in, once started, so the inbox can
    /// link to the thread.
    pub session_id: Option<String>,
}

/// A fire is a catch-up (missed while the app was closed) rather than an
/// on-time tick when it happens this long after the scheduled moment.
const CATCH_UP_GRACE_SECS: i64 = 300;

/// Parse a cron expression and return the next fire time after `after`,
/// as epoch seconds. Errors carry the parser's message so the UI can show
/// why an expression was rejected.
pub fn next_fire_after(
    cron_expr: &str,
    after: i64,
) -> Result<Option<i64>, Box<dyn std::error::Error + Send + Sync>> {
    let schedule = Schedule::from_str(cron_expr)
        .map_err(|e| format!("Invalid schedule expression '{cron_expr}': {e}"))?;
    let after_local: DateTime<Local> = match Utc.timestamp_opt(after, 0) {
        chrono::LocalResult::Single(dt) => dt.with_timezone(&Local),
        _ => return Err(format!("Invalid timestamp {after}").into()),
    };
    Ok(schedule.after(&after_local).next().map(|dt| dt.timestamp()))
}

pub fn list() -> Result<Vec<Routine>, Box<dyn std::error::Error + Send + Sync>> {
    with_db(|conn| {
        let mut stmt = conn.prepare(&format!(
            "SELECT {ROUTINE_COLUMNS} FROM routines ORDER BY created_at DESC"
        ))?;
        let rows = stmt.query_map([], routine_from_row)?;
        Ok(rows.flatten().collect())
    })
}

pub fn get(id: &str) -> Result<Option<Routine>, Box<dyn std::error::Error + Send + Sync>> {
    with_db(|conn| {
        let mut stmt = conn.prepare(&format!(
            "SELECT {ROUTINE_COLUMNS} FROM routines WHERE id = ?1"
        ))?;
        let mut rows = stmt.query_map([id], routine_from_row)?;
        Ok(rows.next().transpose()?)
    })
}

/// Create or update a routine. Validates the cron expression and computes
/// `next_run_at` from `now` (disabled routines carry no next fire).
///
/// `mode` arrives already checked against `ROUTINE_MODES` by
/// `commands::routines`; storing it verbatim keeps the rejection in one
/// place instead of two that can disagree.
#[allow(clippy::too_many_arguments)]
pub fn upsert(
    id: Option<String>,
    name: &str,
    prompt: &str,
    mode: &str,
    project_id: Option<&str>,
    cron_expr: &str,
    enabled: bool,
    now: i64,
) -> Result<Routine, Box<dyn std::error::Error + Send + Sync>> {
    let name = name.trim();
    let prompt = prompt.trim();
    if name.is_empty() {
        return Err("Routine name is required".into());
    }
    if prompt.is_empty() {
        return Err("Routine prompt is required".into());
    }
    let next_run_at = if enabled {
        next_fire_after(cron_expr, now)?
    } else {
        // Validate even when disabled so a bad expression never persists.
        next_fire_after(cron_expr, now)?;
        None
    };

    let routine = Routine {
        id: id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
        name: name.to_string(),
        prompt: prompt.to_string(),
        mode: mode.to_string(),
        project_id: project_id.map(str::to_string),
        cron_expr: cron_expr.to_string(),
        enabled,
        next_run_at,
        last_run_at: None,
        created_at: now,
    };

    with_db(|conn| {
        conn.execute(
            "INSERT INTO routines
                (id, name, prompt, mode, project_id, cron_expr, enabled,
                 next_run_at, last_run_at, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL, ?9)
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                prompt = excluded.prompt,
                mode = excluded.mode,
                project_id = excluded.project_id,
                cron_expr = excluded.cron_expr,
                enabled = excluded.enabled,
                next_run_at = excluded.next_run_at",
            rusqlite::params![
                routine.id,
                routine.name,
                routine.prompt,
                routine.mode,
                routine.project_id,
                routine.cron_expr,
                routine.enabled,
                routine.next_run_at,
                routine.created_at,
            ],
        )?;
        Ok(())
    })?;

    // The upsert preserves last_run_at on existing rows; report it back.
    Ok(get(&routine.id)?.unwrap_or(routine))
}

pub fn delete(id: &str) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    with_db(|conn| {
        conn.execute("DELETE FROM routine_runs WHERE routine_id = ?1", [id])?;
        conn.execute("DELETE FROM routines WHERE id = ?1", [id])?;
        Ok(())
    })
}

/// Routines whose next fire time has arrived.
pub fn due(now: i64) -> Result<Vec<Routine>, Box<dyn std::error::Error + Send + Sync>> {
    with_db(|conn| {
        let mut stmt = conn.prepare(&format!(
            "SELECT {ROUTINE_COLUMNS} FROM routines
             WHERE enabled = 1 AND next_run_at IS NOT NULL AND next_run_at <= ?1"
        ))?;
        let rows = stmt.query_map([now], routine_from_row)?;
        Ok(rows.flatten().collect())
    })
}

/// Record one fire: inserts the `routine_runs` row and advances the
/// routine's schedule. Returns the new run. A fire more than
/// `CATCH_UP_GRACE_SECS` past its scheduled time is marked as a catch-up
/// (the app was closed when the schedule elapsed).
pub fn mark_fired(
    routine: &Routine,
    now: i64,
) -> Result<RoutineRun, Box<dyn std::error::Error + Send + Sync>> {
    let catch_up = routine
        .next_run_at
        .is_some_and(|at| now - at > CATCH_UP_GRACE_SECS);
    let next = next_fire_after(&routine.cron_expr, now)?;
    let run = RoutineRun {
        id: uuid::Uuid::new_v4().to_string(),
        routine_id: routine.id.clone(),
        fired_at: now,
        catch_up,
        status: "fired".to_string(),
        detail: None,
        session_id: None,
    };
    with_db(|conn| {
        conn.execute(
            "INSERT INTO routine_runs (id, routine_id, fired_at, catch_up, status)
             VALUES (?1, ?2, ?3, ?4, 'fired')",
            rusqlite::params![run.id, run.routine_id, run.fired_at, run.catch_up],
        )?;
        conn.execute(
            "UPDATE routines SET next_run_at = ?1, last_run_at = ?2 WHERE id = ?3",
            rusqlite::params![next, now, routine.id],
        )?;
        Ok(())
    })?;
    Ok(run)
}

/// Recent run history, newest first, optionally scoped to one routine.
pub fn list_runs(
    routine_id: Option<&str>,
    limit: u32,
) -> Result<Vec<RoutineRun>, Box<dyn std::error::Error + Send + Sync>> {
    with_db(|conn| {
        let sql = "SELECT id, routine_id, fired_at, catch_up, status, detail, session_id
             FROM routine_runs
             WHERE (?1 IS NULL OR routine_id = ?1)
             ORDER BY fired_at DESC LIMIT ?2";
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map(rusqlite::params![routine_id, limit], run_from_row)?;
        Ok(rows.flatten().collect())
    })
}

/// Frontend reports run progress: started (with the session it landed
/// in), completed, failed, or skipped.
pub fn update_run(
    run_id: &str,
    status: &str,
    detail: Option<&str>,
    session_id: Option<&str>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    const ALLOWED: [&str; 4] = ["started", "completed", "failed", "skipped"];
    if !ALLOWED.contains(&status) {
        return Err(format!("Unknown routine run status '{status}'").into());
    }
    with_db(|conn| {
        conn.execute(
            "UPDATE routine_runs SET status = ?1,
                detail = COALESCE(?2, detail),
                session_id = COALESCE(?3, session_id)
             WHERE id = ?4",
            rusqlite::params![status, detail, session_id, run_id],
        )?;
        Ok(())
    })
}

fn routine_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Routine> {
    Ok(Routine {
        id: row.get(0)?,
        name: row.get(1)?,
        prompt: row.get(2)?,
        mode: normalize_mode(row.get(3)?),
        project_id: row.get(4)?,
        cron_expr: row.get(5)?,
        enabled: row.get(6)?,
        next_run_at: row.get(7)?,
        last_run_at: row.get(8)?,
        created_at: row.get(9)?,
    })
}

/// A stored mode this build does not know — a hand-edited row, or one
/// written by a future version — reads back as Work rather than failing the
/// whole query. A routine the user can see and fix beats a Routines dialog
/// that shows nothing.
fn normalize_mode(stored: String) -> String {
    if ROUTINE_MODES.contains(&stored.as_str()) {
        stored
    } else {
        DEFAULT_ROUTINE_MODE.to_string()
    }
}

fn run_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RoutineRun> {
    Ok(RoutineRun {
        id: row.get(0)?,
        routine_id: row.get(1)?,
        fired_at: row.get(2)?,
        catch_up: row.get(3)?,
        status: row.get(4)?,
        detail: row.get(5)?,
        session_id: row.get(6)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::db::{init_with_connection, run_migrations};
    use rusqlite::Connection;

    /// `DB` is a process-wide OnceCell, so the first unit test to call this
    /// installs the shared in-memory database and the rest reuse it. Tests
    /// therefore key their rows by unique ids rather than assuming an empty
    /// table.
    fn ensure_db() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
    }

    #[test]
    fn migration_74_adds_mode_defaulting_to_work_and_survives_a_re_run() {
        let conn = Connection::open_in_memory().unwrap();
        run_migrations(&conn).expect("migrations apply");

        let (not_null, default): (i64, Option<String>) = conn
            .query_row(
                "SELECT \"notnull\", dflt_value FROM pragma_table_info('routines')
                 WHERE name = 'mode'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("routines.mode exists after migration 74");
        assert_eq!(not_null, 1, "mode must be NOT NULL");
        assert_eq!(default.as_deref(), Some("'work'"));

        // A row written the pre-74 way (no mode column named) is what an
        // existing install holds; the column default has to carry it.
        conn.execute(
            "INSERT INTO routines
                (id, name, prompt, project_id, cron_expr, enabled, created_at)
             VALUES ('legacy', 'Weekly report', 'Summarize the week', NULL,
                     '0 0 9 * * MON', 1, 1)",
            [],
        )
        .expect("insert a pre-migration-shaped routine");

        // Re-running the whole sequence is what every app launch does.
        run_migrations(&conn).expect("migrations re-run cleanly");
        // And re-applying 74 itself — the half-applied case, where the ALTER
        // landed but the marker did not — must not error either.
        conn.execute("DELETE FROM migrations WHERE id = 74", [])
            .expect("clear the migration marker");
        run_migrations(&conn).expect("migration 74 re-applies over its own column");

        let mode: String = conn
            .query_row("SELECT mode FROM routines WHERE id = 'legacy'", [], |row| {
                row.get(0)
            })
            .expect("legacy routine still readable");
        assert_eq!(mode, DEFAULT_ROUTINE_MODE);
    }

    #[test]
    fn a_routine_round_trips_its_mode_through_create_read_and_update() {
        ensure_db();
        let id = "mode-round-trip";
        let now = chrono::Local::now().timestamp();

        let created = upsert(
            Some(id.to_string()),
            "Regenerate the client",
            "Regenerate the API client, then run the migration check",
            "code",
            None,
            "0 0 9 * * MON",
            true,
            now,
        )
        .expect("create the routine");
        assert_eq!(created.mode, "code");

        let read = get(id).expect("read the routine").expect("routine exists");
        assert_eq!(read.mode, "code");
        assert!(list()
            .expect("list routines")
            .iter()
            .any(|routine| routine.id == id && routine.mode == "code"));

        // The scheduler reads through `due`, and its payload is what the
        // fire path launches with — the mode has to survive that query too.
        let far_future = now + 10 * 365 * 24 * 3600;
        assert!(due(far_future)
            .expect("query due routines")
            .iter()
            .any(|routine| routine.id == id && routine.mode == "code"));

        let updated = upsert(
            Some(id.to_string()),
            "Regenerate the client",
            "Regenerate the API client, then run the migration check",
            "work",
            None,
            "0 0 9 * * MON",
            true,
            now,
        )
        .expect("update the routine");
        assert_eq!(updated.mode, "work");
        assert_eq!(
            get(id).expect("re-read").expect("routine exists").mode,
            "work"
        );

        delete(id).expect("clean up");
    }

    #[test]
    fn an_unknown_stored_mode_reads_back_as_work() {
        assert_eq!(normalize_mode("code".to_string()), "code");
        // Plan and Grounded Research are rejected at the command boundary;
        // a hand-edited row holding one must not break the whole list.
        assert_eq!(normalize_mode("plan".to_string()), DEFAULT_ROUTINE_MODE);
        assert_eq!(normalize_mode(String::new()), DEFAULT_ROUTINE_MODE);
    }

    #[test]
    fn next_fire_advances_past_the_reference_time() {
        // Every day at 09:00 local.
        let now = chrono::Local::now().timestamp();
        let next = next_fire_after("0 0 9 * * *", now).unwrap().unwrap();
        assert!(next > now);
        // Within the next 24h.
        assert!(next <= now + 24 * 3600 + 60);
    }

    #[test]
    fn invalid_cron_is_rejected_with_the_parser_message() {
        let err = next_fire_after("not a cron", 0).unwrap_err();
        assert!(err.to_string().contains("Invalid schedule expression"));
    }

    #[test]
    fn weekly_cron_lands_on_the_requested_weekday() {
        // Mondays at 10:00 local (cron day-of-week: MON).
        let now = chrono::Local::now().timestamp();
        let next = next_fire_after("0 0 10 * * MON", now).unwrap().unwrap();
        let dt = chrono::Local.timestamp_opt(next, 0).single().unwrap();
        use chrono::Datelike;
        assert_eq!(dt.weekday(), chrono::Weekday::Mon);
    }

    #[test]
    fn update_run_rejects_unknown_statuses() {
        let err = update_run("r1", "exploded", None, None).unwrap_err();
        assert!(err.to_string().contains("Unknown routine run status"));
    }
}
