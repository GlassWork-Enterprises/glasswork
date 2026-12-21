//! Run-scoped durable storage for oversized tool results.
//!
//! The bounded-results contract: when a tool produces more result than its
//! model-facing projection may carry, the FULL host result is stored here under an opaque handle and
//! the transcript gets a bounded preview naming that handle. The model then
//! slices the handle instead of the run re-dumping raw data into context.
//!
//! Scope and lifetime:
//! - A handle is readable only by the run that minted it: its owner is the
//!   run's id (stored in the historically named `run_session_id` column),
//!   never the session id, because every surface reuses one session id
//!   across runs and an overlapping run on the same session must neither
//!   read nor delete another run's handles. Cross-run reads answer "unknown
//!   handle" — indistinguishable from a missing id, so a prompt-injected
//!   foreign handle id confirms nothing.
//! - Byte quotas: per-run and app-wide, oldest-evicted-first. The handle just
//!   minted always survives — quotas evict OLDER handles.
//! - `sweep` reconciles orphans in both directions (row without file, file
//!   without row) and expires handles older than `HANDLE_MAX_AGE_SECONDS`.
//!   It runs at DB startup; run-terminal cleanup calls `delete_for_run`.
//! - Payload files are written whole then renamed into place, so a handle
//!   whose write was interrupted is never served.
//!
//! Snapshot binding (`model_id`/`snapshot_id`/`ledger_seq`) is carried but
//! optional; the envelope increment threads real values through.

use rusqlite::{Connection, OptionalExtension};
use std::path::{Path, PathBuf};
use uuid::Uuid;

use super::db;

type StorageResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Older handles are evicted once a run's stored payloads pass this.
pub const PER_RUN_QUOTA_BYTES: u64 = 64 * 1024 * 1024;
/// App-wide ceiling across all runs, enforced after the per-run quota.
pub const APP_QUOTA_BYTES: u64 = 1024 * 1024 * 1024;
/// Handles older than this are expired by the startup sweep even when the
/// run-terminal cleanup never fired (crash, force quit).
pub const HANDLE_MAX_AGE_SECONDS: i64 = 7 * 24 * 60 * 60;
/// Hard cap for one `read_slice` page.
pub const SLICE_MAX_BYTES: usize = 32 * 1024;

#[derive(Debug, Clone)]
pub struct ToolResultHandle {
    pub id: String,
    pub run_session_id: String,
    pub tool_name: String,
    pub payload_bytes: u64,
}

/// The model version a stored result was computed against (C1 snapshot
/// binding). Slices echo it beside the model's CURRENT sequence so the
/// agent always knows whether it is reading history or live state.
#[derive(Debug, Clone, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HandleBinding {
    #[serde(alias = "model_id")]
    pub model_id: String,
    #[serde(default, alias = "snapshot_id")]
    pub snapshot_id: Option<String>,
    #[serde(alias = "ledger_seq")]
    pub ledger_seq: i64,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandleSlice {
    pub handle_id: String,
    pub content: String,
    pub offset_bytes: u64,
    pub returned_bytes: u64,
    pub total_bytes: u64,
    pub has_more: bool,
    /// Binding echo: absent for results with no spreadsheet identity.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ledger_seq: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_ledger_seq: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_snapshot_id: Option<String>,
    /// True when the model moved since this result was stored: the slice
    /// is HISTORY, not live state — re-query for current values.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stale: Option<bool>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SweepStats {
    pub expired: usize,
    pub orphan_rows: usize,
    pub orphan_files: usize,
}

/// Directory payload files live in at runtime. `None` until `db::init` has
/// recorded the app data dir (integration tests pass an explicit root).
pub fn payload_root() -> Option<PathBuf> {
    db::app_data_dir().map(|dir| dir.join("tool_result_handles"))
}

/// Store `payload` under a fresh handle owned by `run_id`, with its payload
/// file under `root` (normally [`payload_root`]). Best-effort callers treat
/// an Err as "no handle" and fall back to a plain preview.
pub fn mint(
    root: &Path,
    run_id: &str,
    tool_name: &str,
    payload: &str,
    binding: Option<&HandleBinding>,
) -> StorageResult<ToolResultHandle> {
    db::with_db(|conn| mint_with(conn, root, run_id, tool_name, payload, binding))
}

/// Page a stored payload. `Ok(None)` covers both an unknown id and a handle
/// owned by another run — the caller cannot tell which, by design.
///
/// The ownership check holds the global DB lock; the file read happens
/// AFTER it is released — a multi-MB payload must never stall every other
/// DB user for the duration of its I/O (review finding 17).
pub fn read_slice(
    handle_id: &str,
    run_id: &str,
    offset_bytes: u64,
    max_bytes: usize,
) -> StorageResult<Option<HandleSlice>> {
    let root = payload_root().ok_or("tool-result handle storage is not initialized")?;
    let Some(binding) = db::with_db(|conn| handle_access(conn, handle_id, run_id))? else {
        return Ok(None);
    };
    let Some(mut slice) = read_slice_window(&root, handle_id, offset_bytes, max_bytes)? else {
        return Ok(None);
    };
    // Staleness echo (C1): the slice names the version it was computed
    // against AND the model's current one. Best-effort — an unbound
    // handle (no spreadsheet identity) or a deleted model just omits it.
    let current_identity = binding
        .model_id
        .as_deref()
        .and_then(|model_id| super::spreadsheet_model::model_ledger_identity(model_id).ok());
    stamp_binding_echo(&mut slice, binding, current_identity);
    Ok(Some(slice))
}

fn stamp_binding_echo(
    slice: &mut HandleSlice,
    binding: StoredBinding,
    current_identity: Option<(Option<String>, i64)>,
) {
    let Some(model_id) = binding.model_id else {
        return;
    };
    slice.current_ledger_seq = current_identity.as_ref().map(|(_, seq)| *seq);
    slice.current_snapshot_id = current_identity.as_ref().and_then(|(id, _)| id.clone());
    slice.stale = match (binding.ledger_seq, current_identity) {
        (Some(stored), Some((snapshot, current))) => {
            Some(stored != current || binding.snapshot_id != snapshot)
        }
        _ => None,
    };
    slice.model_id = Some(model_id);
    slice.snapshot_id = binding.snapshot_id;
    slice.ledger_seq = binding.ledger_seq;
}

/// Stored binding columns for an OWNED handle; `None` for unknown ids and
/// other runs' handles alike.
struct StoredBinding {
    model_id: Option<String>,
    snapshot_id: Option<String>,
    ledger_seq: Option<i64>,
}

/// Run-terminal cleanup: a finished run's handles are dead weight. Deletes
/// only `run_id`'s, so a newer run on the same session keeps its own.
pub fn delete_for_run(root: &Path, run_id: &str) -> StorageResult<usize> {
    db::with_db(|conn| delete_for_run_with(conn, root, run_id))
}

pub(crate) fn mint_with(
    conn: &Connection,
    root: &Path,
    run_session_id: &str,
    tool_name: &str,
    payload: &str,
    binding: Option<&HandleBinding>,
) -> StorageResult<ToolResultHandle> {
    let id = format!("trh_{}", Uuid::new_v4().simple());
    std::fs::create_dir_all(root)?;
    // Whole-file write, then rename: an interrupted write leaves a temp file
    // (swept later), never a servable half-payload.
    let final_path = payload_path(root, &id);
    let temp_path = root.join(format!("{id}.tmp"));
    std::fs::write(&temp_path, payload)?;
    std::fs::rename(&temp_path, &final_path)?;

    let payload_bytes = payload.len() as u64;
    let inserted = conn.execute(
        "INSERT INTO tool_result_handles
         (id, run_session_id, tool_name, model_id, snapshot_id, ledger_seq,
          payload_bytes, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        rusqlite::params![
            id,
            run_session_id,
            tool_name,
            binding.map(|b| b.model_id.as_str()),
            binding.and_then(|b| b.snapshot_id.as_deref()),
            binding.map(|b| b.ledger_seq),
            payload_bytes as i64,
            chrono::Utc::now().timestamp(),
        ],
    );
    if let Err(error) = inserted {
        let _ = std::fs::remove_file(&final_path);
        return Err(error.into());
    }

    // Quotas evict OLDER handles only; the handle just minted always
    // survives (a single over-quota payload is stored whole and the next
    // mint evicts it in turn).
    evict_over_quota(conn, root, Some(run_session_id), &id, PER_RUN_QUOTA_BYTES)?;
    evict_over_quota(conn, root, None, &id, APP_QUOTA_BYTES)?;

    Ok(ToolResultHandle {
        id,
        run_session_id: run_session_id.to_string(),
        tool_name: tool_name.to_string(),
        payload_bytes,
    })
}

#[cfg(test)]
pub(crate) fn read_slice_with(
    conn: &Connection,
    root: &Path,
    handle_id: &str,
    run_session_id: &str,
    offset_bytes: u64,
    max_bytes: usize,
) -> StorageResult<Option<HandleSlice>> {
    if handle_access(conn, handle_id, run_session_id)?.is_none() {
        // Unknown id and foreign id answer identically.
        return Ok(None);
    }
    read_slice_window(root, handle_id, offset_bytes, max_bytes)
}

fn handle_access(
    conn: &Connection,
    handle_id: &str,
    run_session_id: &str,
) -> StorageResult<Option<StoredBinding>> {
    type BindingRow = (String, Option<String>, Option<String>, Option<i64>);
    let row: Option<BindingRow> = conn
        .query_row(
            "SELECT run_session_id, model_id, snapshot_id, ledger_seq
             FROM tool_result_handles WHERE id = ?1",
            rusqlite::params![handle_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?;
    Ok(match row {
        Some((owner, model_id, snapshot_id, ledger_seq)) if owner == run_session_id => {
            Some(StoredBinding {
                model_id,
                snapshot_id,
                ledger_seq,
            })
        }
        _ => None,
    })
}

/// Seek-window page read: only the requested window (plus boundary slack)
/// is ever held in memory, whatever the payload size. Guarantees progress:
/// a page always carries at least one full character when any remain, even
/// when `max_bytes` is smaller than the character (review finding 23 — the
/// old floor-only logic could return an empty page with `has_more: true`,
/// looping a protocol-following model forever).
fn read_slice_window(
    root: &Path,
    handle_id: &str,
    offset_bytes: u64,
    max_bytes: usize,
) -> StorageResult<Option<HandleSlice>> {
    use std::io::{Read, Seek, SeekFrom};

    let Ok(mut file) = std::fs::File::open(payload_path(root, handle_id)) else {
        // Row without file: an interrupted mint or external deletion. Treat
        // as missing; the sweep reconciles the row.
        return Ok(None);
    };
    let total_bytes = file.metadata()?.len();
    let start = offset_bytes.min(total_bytes);
    file.seek(SeekFrom::Start(start))?;

    let cap = max_bytes.clamp(1, SLICE_MAX_BYTES);
    // Slack covers a leading continuation-byte skip (≤3) plus one full
    // character past the cap for the progress guarantee.
    let mut buffer = vec![0u8; cap + 8];
    let mut filled = 0usize;
    loop {
        let read = file.read(&mut buffer[filled..])?;
        if read == 0 {
            break;
        }
        filled += read;
        if filled == buffer.len() {
            break;
        }
    }
    buffer.truncate(filled);

    // An arbitrary byte offset can land inside a UTF-8 character: skip
    // leading continuation bytes to the next character start.
    let lead = buffer
        .iter()
        .take(3)
        .take_while(|byte| (**byte & 0xC0) == 0x80)
        .count();
    let window = &buffer[lead..];
    let valid = match std::str::from_utf8(window) {
        Ok(text) => text,
        // The window may end mid-character; keep the valid prefix.
        Err(error) => std::str::from_utf8(&window[..error.valid_up_to()]).unwrap_or(""),
    };
    // Trim to the cap on a char boundary — but always keep at least one
    // character when any decoded (progress guarantee; may exceed the cap
    // by up to 3 bytes).
    let mut end = valid.len().min(cap);
    while end > 0 && !valid.is_char_boundary(end) {
        end -= 1;
    }
    if end == 0 {
        end = valid.chars().next().map(char::len_utf8).unwrap_or(0);
    }
    let content = valid[..end].to_string();
    let content_start = start + lead as u64;
    Ok(Some(HandleSlice {
        handle_id: handle_id.to_string(),
        returned_bytes: content.len() as u64,
        offset_bytes: content_start,
        has_more: (content_start + content.len() as u64) < total_bytes,
        total_bytes,
        content,
        model_id: None,
        snapshot_id: None,
        ledger_seq: None,
        current_ledger_seq: None,
        current_snapshot_id: None,
        stale: None,
    }))
}

pub(crate) fn delete_for_run_with(
    conn: &Connection,
    root: &Path,
    run_id: &str,
) -> StorageResult<usize> {
    let ids = collect_ids(
        conn,
        "SELECT id FROM tool_result_handles WHERE run_session_id = ?1",
        rusqlite::params![run_id],
    )?;
    for id in &ids {
        let _ = std::fs::remove_file(payload_path(root, id));
    }
    conn.execute(
        "DELETE FROM tool_result_handles WHERE run_session_id = ?1",
        rusqlite::params![run_id],
    )?;
    Ok(ids.len())
}

pub(crate) fn sweep_with(conn: &Connection, root: &Path, now: i64) -> StorageResult<SweepStats> {
    let mut stats = SweepStats::default();

    // Expired handles: full delete (row + file).
    let cutoff = now - HANDLE_MAX_AGE_SECONDS;
    let expired = collect_ids(
        conn,
        "SELECT id FROM tool_result_handles WHERE created_at < ?1",
        rusqlite::params![cutoff],
    )?;
    for id in &expired {
        let _ = std::fs::remove_file(payload_path(root, id));
        conn.execute(
            "DELETE FROM tool_result_handles WHERE id = ?1",
            rusqlite::params![id],
        )?;
        stats.expired += 1;
    }

    // Rows whose payload file is gone.
    let all = collect_ids(conn, "SELECT id FROM tool_result_handles", [])?;
    let mut live_ids = std::collections::HashSet::new();
    for id in all {
        if payload_path(root, &id).exists() {
            live_ids.insert(id);
        } else {
            conn.execute(
                "DELETE FROM tool_result_handles WHERE id = ?1",
                rusqlite::params![id],
            )?;
            stats.orphan_rows += 1;
        }
    }

    // Files without rows — includes interrupted `.tmp` writes.
    if let Ok(entries) = std::fs::read_dir(root) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let id = name.trim_end_matches(".json").trim_end_matches(".tmp");
            if name.ends_with(".tmp") || !live_ids.contains(id) {
                let _ = std::fs::remove_file(entry.path());
                stats.orphan_files += 1;
            }
        }
    }

    Ok(stats)
}

fn evict_over_quota(
    conn: &Connection,
    root: &Path,
    run_session_id: Option<&str>,
    protected_id: &str,
    quota: u64,
) -> StorageResult<()> {
    loop {
        let total: i64 = match run_session_id {
            Some(session) => conn.query_row(
                "SELECT COALESCE(SUM(payload_bytes), 0) FROM tool_result_handles
                 WHERE run_session_id = ?1",
                rusqlite::params![session],
                |row| row.get(0),
            )?,
            None => conn.query_row(
                "SELECT COALESCE(SUM(payload_bytes), 0) FROM tool_result_handles",
                [],
                |row| row.get(0),
            )?,
        };
        if (total.max(0) as u64) <= quota {
            return Ok(());
        }
        let oldest: Option<String> = match run_session_id {
            Some(session) => conn
                .query_row(
                    "SELECT id FROM tool_result_handles
                     WHERE run_session_id = ?1 AND id != ?2
                     ORDER BY created_at ASC, id ASC LIMIT 1",
                    rusqlite::params![session, protected_id],
                    |row| row.get(0),
                )
                .optional()?,
            None => conn
                .query_row(
                    "SELECT id FROM tool_result_handles WHERE id != ?1
                     ORDER BY created_at ASC, id ASC LIMIT 1",
                    rusqlite::params![protected_id],
                    |row| row.get(0),
                )
                .optional()?,
        };
        let Some(oldest) = oldest else {
            return Ok(()); // only the protected handle remains
        };
        // Recorded eviction (C1 acceptance): a model later naming this id
        // gets "unknown handle"; the log is the only witness to why.
        tracing::info!(
            "Evicting tool-result handle {oldest} over the {} quota ({total} bytes stored)",
            match run_session_id {
                Some(session) => format!("per-run ({session})"),
                None => "app-wide".to_string(),
            }
        );
        let _ = std::fs::remove_file(payload_path(root, &oldest));
        conn.execute(
            "DELETE FROM tool_result_handles WHERE id = ?1",
            rusqlite::params![oldest],
        )?;
    }
}

fn payload_path(root: &Path, handle_id: &str) -> PathBuf {
    root.join(format!("{handle_id}.json"))
}

fn collect_ids<P: rusqlite::Params>(
    conn: &Connection,
    sql: &str,
    params: P,
) -> StorageResult<Vec<String>> {
    let mut statement = conn.prepare(sql)?;
    let rows = statement.query_map(params, |row| row.get::<_, String>(0))?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn harness() -> (Connection, tempfile::TempDir) {
        let conn = Connection::open_in_memory().expect("open db");
        super::super::db::run_migrations(&conn).expect("migrations");
        (conn, tempfile::tempdir().expect("tempdir"))
    }

    #[test]
    fn mint_slice_round_trip_pages_in_order() {
        let (conn, dir) = harness();
        let payload = format!("{{\"rows\":[{}]}}", "1,".repeat(10_000));
        let handle = mint_with(
            &conn,
            dir.path(),
            "run-a",
            "spreadsheet_model_query",
            &payload,
            None,
        )
        .unwrap();
        assert_eq!(handle.payload_bytes, payload.len() as u64);

        let mut rebuilt = String::new();
        let mut offset = 0u64;
        loop {
            let slice = read_slice_with(&conn, dir.path(), &handle.id, "run-a", offset, 8_192)
                .unwrap()
                .expect("own handle readable");
            rebuilt.push_str(&slice.content);
            offset = slice.offset_bytes + slice.returned_bytes;
            if !slice.has_more {
                break;
            }
        }
        assert_eq!(rebuilt, payload);
    }

    #[test]
    fn foreign_and_unknown_handles_answer_identically() {
        let (conn, dir) = harness();
        let handle = mint_with(&conn, dir.path(), "run-a", "inspect", "secret rows", None).unwrap();
        let foreign = read_slice_with(&conn, dir.path(), &handle.id, "run-b", 0, 1024).unwrap();
        let unknown = read_slice_with(&conn, dir.path(), "trh_missing", "run-b", 0, 1024).unwrap();
        assert!(foreign.is_none());
        assert!(unknown.is_none());
    }

    #[test]
    fn per_run_quota_evicts_oldest_but_never_the_newest() {
        let (conn, dir) = harness();
        // Two prior handles whose RECORDED size fills the quota (eviction
        // reads recorded sizes, so inflating them exercises the real path
        // without writing 80MB in a unit test), then a fresh mint triggers
        // eviction: oldest goes, the newer survivor and the fresh mint stay.
        let first = mint_with(&conn, dir.path(), "run-a", "inspect", "first", None).unwrap();
        let second = mint_with(&conn, dir.path(), "run-a", "inspect", "second", None).unwrap();
        for id in [&first.id, &second.id] {
            conn.execute(
                "UPDATE tool_result_handles SET payload_bytes = ?1 WHERE id = ?2",
                rusqlite::params![(40u64 * 1024 * 1024) as i64, id],
            )
            .unwrap();
        }
        // Distinct created_at ordering: age `first` so eviction order is
        // deterministic even within the same second.
        conn.execute(
            "UPDATE tool_result_handles SET created_at = created_at - 10 WHERE id = ?1",
            rusqlite::params![first.id],
        )
        .unwrap();

        let third = mint_with(&conn, dir.path(), "run-a", "inspect", "third", None).unwrap();
        assert!(
            read_slice_with(&conn, dir.path(), &first.id, "run-a", 0, 64)
                .unwrap()
                .is_none(),
            "oldest handle should be evicted over quota"
        );
        assert!(!payload_path(dir.path(), &first.id).exists());
        for survivor in [&second.id, &third.id] {
            assert!(read_slice_with(&conn, dir.path(), survivor, "run-a", 0, 64)
                .unwrap()
                .is_some());
        }
    }

    #[test]
    fn sweep_expires_old_handles_and_reconciles_orphans_both_ways() {
        let (conn, dir) = harness();
        let kept = mint_with(&conn, dir.path(), "run-a", "inspect", "fresh", None).unwrap();
        let expired = mint_with(&conn, dir.path(), "run-a", "inspect", "old", None).unwrap();
        conn.execute(
            "UPDATE tool_result_handles SET created_at = created_at - ?1 WHERE id = ?2",
            rusqlite::params![HANDLE_MAX_AGE_SECONDS + 60, expired.id],
        )
        .unwrap();
        // Row without file.
        let rowless = mint_with(&conn, dir.path(), "run-a", "inspect", "gone", None).unwrap();
        std::fs::remove_file(payload_path(dir.path(), &rowless.id)).unwrap();
        // File without row, plus an interrupted temp write.
        std::fs::write(payload_path(dir.path(), "trh_stray"), "stray").unwrap();
        std::fs::write(dir.path().join("trh_half.tmp"), "half").unwrap();

        let stats = sweep_with(&conn, dir.path(), chrono::Utc::now().timestamp()).unwrap();
        assert_eq!(stats.expired, 1);
        assert_eq!(stats.orphan_rows, 1);
        assert_eq!(stats.orphan_files, 2);
        assert!(read_slice_with(&conn, dir.path(), &kept.id, "run-a", 0, 64)
            .unwrap()
            .is_some());
        assert!(!payload_path(dir.path(), &expired.id).exists());
    }

    #[test]
    fn run_terminal_delete_removes_only_that_runs_handles() {
        let (conn, dir) = harness();
        let mine = mint_with(&conn, dir.path(), "run-a", "inspect", "a", None).unwrap();
        let other = mint_with(&conn, dir.path(), "run-b", "inspect", "b", None).unwrap();
        assert_eq!(delete_for_run_with(&conn, dir.path(), "run-a").unwrap(), 1);
        assert!(!payload_path(dir.path(), &mine.id).exists());
        assert!(
            read_slice_with(&conn, dir.path(), &other.id, "run-b", 0, 64)
                .unwrap()
                .is_some()
        );
    }

    /// C1 staleness echo: a bound slice names the version it was computed
    /// against, the current version, and whether they diverge — "this is
    /// history" is explicit, never inferred.
    #[test]
    fn bound_slices_echo_staleness_against_the_current_ledger() {
        let (conn, dir) = harness();
        let body = serde_json::to_string_pretty(&serde_json::json!({
            "modelId": "sheet_model_x", "snapshotId": "snap_1", "ledgerSeq": 41,
            "rows": [[1, 2, 3]],
        }))
        .unwrap()
            + "\n\nSources: synthetic fixture";
        let binding = crate::agent::result_projection::extract_result_binding(&body).unwrap();
        let handle = mint_with(
            &conn,
            dir.path(),
            "run-a",
            "spreadsheet_model_query",
            &body,
            Some(&binding),
        )
        .unwrap();
        let mut slice = read_slice_with(&conn, dir.path(), &handle.id, "run-a", 0, 64)
            .unwrap()
            .unwrap();
        let stored = handle_access(&conn, &handle.id, "run-a").unwrap().unwrap();

        // Model unchanged: stale=false.
        stamp_binding_echo(&mut slice, stored, Some((Some("snap_1".into()), 41)));
        assert_eq!(slice.stale, Some(false));
        assert_eq!(slice.ledger_seq, Some(41));
        assert_eq!(slice.snapshot_id.as_deref(), Some("snap_1"));

        // Model moved: stale=true with both sequences visible.
        let stored = handle_access(&conn, &handle.id, "run-a").unwrap().unwrap();
        stamp_binding_echo(&mut slice, stored, Some((Some("snap_1".into()), 44)));
        assert_eq!(slice.stale, Some(true));
        assert_eq!(slice.current_ledger_seq, Some(44));

        // A replaced snapshot also invalidates the result at the same seq.
        let stored = handle_access(&conn, &handle.id, "run-a").unwrap().unwrap();
        stamp_binding_echo(&mut slice, stored, Some((Some("snap_2".into()), 41)));
        assert_eq!(slice.stale, Some(true));
        assert_eq!(slice.current_snapshot_id.as_deref(), Some("snap_2"));
    }

    /// Review finding 23: a 1-byte page request against a multibyte char
    /// used to return an EMPTY page with has_more=true — a protocol-
    /// following model would loop forever at the same offset. Pages now
    /// always progress by at least one full character.
    #[test]
    fn tiny_page_requests_always_make_progress() {
        let (conn, dir) = harness();
        let handle =
            mint_with(&conn, dir.path(), "run-a", "inspect", &"é".repeat(5), None).unwrap();
        let mut offset = 0u64;
        let mut rebuilt = String::new();
        for _ in 0..12 {
            let slice = read_slice_with(&conn, dir.path(), &handle.id, "run-a", offset, 1)
                .unwrap()
                .unwrap();
            assert!(
                slice.returned_bytes > 0 || !slice.has_more,
                "empty page with has_more would loop forever"
            );
            rebuilt.push_str(&slice.content);
            offset = slice.offset_bytes + slice.returned_bytes;
            if !slice.has_more {
                break;
            }
        }
        assert_eq!(rebuilt, "é".repeat(5));
    }

    #[test]
    fn slices_never_split_multibyte_characters() {
        let (conn, dir) = harness();
        let payload = "é".repeat(100); // 2 bytes each
        let handle = mint_with(&conn, dir.path(), "run-a", "inspect", &payload, None).unwrap();
        let slice = read_slice_with(&conn, dir.path(), &handle.id, "run-a", 3, 5)
            .unwrap()
            .unwrap();
        // Offsets snap to char boundaries; content is always valid UTF-8
        // that concatenates back into the original.
        assert!(slice.offset_bytes.is_multiple_of(2));
        assert!(slice.content.chars().all(|c| c == 'é'));
    }
}
