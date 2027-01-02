//! Durable record of what each tool result looked like TO THE MODEL.
//!
//! Every other store keeps a preview: `tool_calls.output_json`,
//! `run_events.detail_json` and the conversation ledger cut a result to a few
//! hundred characters, and `tool_result_handles` keeps only oversized raw
//! payloads and deletes them when the run ends. Reviewing a production run
//! therefore meant inferring each result's size from token-usage deltas, and
//! the exact text of a failing result could not be read at all.
//!
//! What is recorded: the agent loop appends one line per tool call at the
//! point where the model-facing payload is final — AFTER post-tool hooks,
//! AFTER the bounded-results projection, with any loop-appended reminders —
//! and passes it through the outbound secret scrub (`llm::redact`, SL6)
//! first. History keeps the unscrubbed text and `LlmManager` scrubs every
//! request on its way out, so the scrubbed text is what the provider
//! received; recording it also keeps pattern-matched secrets (a `cat .env`)
//! off disk. Hooks are not that scrub: production registers none that
//! redacts. All of this is deliberate: the raw result answers "what did the
//! tool produce", which the tool can reproduce; this file answers "what did
//! the model read", which nothing else can. Images are not recorded. Later
//! compaction of the transcript is not reflected here.
//!
//! Layout: `<app data>/run_results/<run id>.jsonl`, one JSON object per line:
//! `{seq, at, toolCallId, toolName, success, payloadBytes, payload}`. Only
//! thread-backed runs (those with a `thread_runs` id) are recorded. Each
//! append is one write of one whole line to an append-only file, so a run
//! that dies keeps every line already written, and `read_with` skips a line
//! a crash cut short. The directory is 0700 and the files 0600 on unix.
//!
//! Reading it (developer forensics — there is no IPC command or UI):
//!
//! ```text
//! cd "<app data>/run_results"
//! jq -c '{seq, toolName, success, payloadBytes}' run_<uuid>.jsonl
//! jq -r 'select(.seq == 12) | .payload' run_<uuid>.jsonl
//! ```
//!
//! Retention (`sweep`, once per launch from `storage::retention`), in order:
//! files not appended to for `MAX_AGE_SECONDS` go; files whose run id is no
//! longer in `thread_runs` go — this is how deleting a thread removes its
//! recorded content, at most one launch later; then the oldest files go
//! until the directory fits `MAX_TOTAL_BYTES`. The newest file is never
//! removed by the byte cap, even when it alone exceeds it: the latest run is
//! the one most likely to be under review, and the age limit still bounds
//! it. Limits are constants, not settings. Nothing sweeps between launches,
//! so an app left open can run over the cap until it next starts.

use rusqlite::Connection;
use std::collections::HashSet;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use super::db;

type StorageResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Files not appended to for this long are removed by the sweep.
pub const MAX_AGE_SECONDS: i64 = 30 * 24 * 60 * 60;
/// Ceiling for the whole directory, enforced oldest-first after the age and
/// orphan rules.
pub const MAX_TOTAL_BYTES: u64 = 256 * 1024 * 1024;

const FILE_EXTENSION: &str = "jsonl";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunResultEntry {
    /// Position of this tool result within the run, from 0. The loop stops
    /// recording a run at its first failed append, so there are no gaps: a
    /// record that ends early is one whose append failed.
    pub seq: u64,
    /// RFC 3339 time the result was handed to the model.
    pub at: String,
    pub tool_call_id: String,
    pub tool_name: String,
    pub success: bool,
    pub payload_bytes: u64,
    /// The text of the tool-result message as the provider received it:
    /// the loop's final payload after the outbound secret scrub.
    pub payload: String,
}

impl RunResultEntry {
    /// An entry stamped with the current time.
    pub fn now(
        seq: u64,
        tool_call_id: &str,
        tool_name: &str,
        success: bool,
        payload: &str,
    ) -> Self {
        Self {
            seq,
            at: chrono::Utc::now().to_rfc3339(),
            tool_call_id: tool_call_id.to_string(),
            tool_name: tool_name.to_string(),
            success,
            payload_bytes: payload.len() as u64,
            payload: payload.to_string(),
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SweepStats {
    pub expired: usize,
    pub orphaned: usize,
    pub over_cap: usize,
}

/// Directory the records live in at runtime. `None` until `db::init` has
/// recorded the app data dir — which a test harness can never do, so a test
/// records nothing unless it passes an explicit root or sets the stand-in
/// below.
pub fn root() -> Option<PathBuf> {
    let app_data_dir = db::app_data_dir();
    #[cfg(test)]
    let app_data_dir = app_data_dir.or_else(test_app_data_dir::current);
    app_data_dir.map(|dir| dir.join("run_results"))
}

/// A test's stand-in for the app data dir, which never resolves inside a
/// test harness. It exists so tests can prove the two PRODUCTION callers of
/// `root()` — the loop builder's default and the launch sweep — really go
/// through it; every other test passes an explicit root. A test that has an
/// agent replace a text file sets it too: `storage::file_backups` keeps the
/// copy there. Thread-local and cleared when the guard drops, so it cannot
/// leak into another test.
#[cfg(test)]
pub(crate) mod test_app_data_dir {
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};

    thread_local! {
        static DIR: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    }

    pub(crate) struct Guard(());

    pub(crate) fn set(dir: &Path) -> Guard {
        DIR.with(|slot| *slot.borrow_mut() = Some(dir.to_path_buf()));
        Guard(())
    }

    pub(crate) fn current() -> Option<PathBuf> {
        DIR.with(|slot| slot.borrow().clone())
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            DIR.with(|slot| *slot.borrow_mut() = None);
        }
    }
}

pub fn append_with(root: &Path, run_id: &str, entry: &RunResultEntry) -> StorageResult<()> {
    let path = record_path(root, run_id)?;
    create_private_dir(root)?;
    // The whole line goes down in one write to an O_APPEND file: a crash
    // can cut the LAST line short but never interleave or damage earlier
    // ones. No fsync — the record has to survive the app dying, not the
    // machine losing power.
    let mut line = serde_json::to_string(entry)?;
    line.push('\n');
    let mut options = std::fs::OpenOptions::new();
    options.append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        // O_NOFOLLOW: a symlink planted at the record path is refused, not
        // written through — the same stance the sweep takes on links.
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    options.open(path)?.write_all(line.as_bytes())?;
    Ok(())
}

/// Entries in the order they were appended. A run with no record reads as
/// empty; a line that does not parse (a write a crash cut short) is skipped.
pub fn read_with(root: &Path, run_id: &str) -> StorageResult<Vec<RunResultEntry>> {
    let path = record_path(root, run_id)?;
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    Ok(text
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect())
}

/// Startup retention against the database's own list of runs. The caller
/// holds the DB connection for the whole sweep, so no run can start (and
/// begin appending) between reading the live ids and removing orphans.
pub(crate) fn sweep_with(conn: &Connection, root: &Path, now: i64) -> StorageResult<SweepStats> {
    let mut statement = conn.prepare("SELECT id FROM thread_runs")?;
    let live_run_ids = statement
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<HashSet<_>, _>>()?;
    Ok(sweep(root, &live_run_ids, now))
}

/// Apply the retention rules in the module doc to `root`. Only
/// `<run id>.jsonl` files are ever considered; anything else is left alone.
pub fn sweep(root: &Path, live_run_ids: &HashSet<String>, now: i64) -> SweepStats {
    sweep_with_limits(root, live_run_ids, now, MAX_AGE_SECONDS, MAX_TOTAL_BYTES)
}

fn sweep_with_limits(
    root: &Path,
    live_run_ids: &HashSet<String>,
    now: i64,
    max_age_seconds: i64,
    max_total_bytes: u64,
) -> SweepStats {
    struct Record {
        path: PathBuf,
        modified: i64,
        bytes: u64,
    }

    let mut stats = SweepStats::default();
    let Ok(entries) = std::fs::read_dir(root) else {
        return stats; // nothing recorded yet
    };
    let mut kept = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let run_id = path.file_stem().and_then(|stem| stem.to_str());
        let is_record = path.extension().is_some_and(|ext| ext == FILE_EXTENSION);
        // DirEntry::metadata does not follow symlinks, so a link is not a
        // file here and is never removed or counted.
        let (Some(run_id), true, Ok(metadata)) = (run_id, is_record, entry.metadata()) else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let modified = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|age| age.as_secs() as i64)
            .unwrap_or(now);
        if now - modified > max_age_seconds {
            let _ = std::fs::remove_file(&path);
            stats.expired += 1;
        } else if !live_run_ids.contains(run_id) {
            let _ = std::fs::remove_file(&path);
            stats.orphaned += 1;
        } else {
            kept.push(Record {
                path,
                modified,
                bytes: metadata.len(),
            });
        }
    }

    // Byte cap, oldest first. The newest file always survives (module doc).
    kept.sort_by(|a, b| (a.modified, &a.path).cmp(&(b.modified, &b.path)));
    let mut total: u64 = kept.iter().map(|record| record.bytes).sum();
    let evictable = kept.len().saturating_sub(1);
    for record in kept.iter().take(evictable) {
        if total <= max_total_bytes {
            break;
        }
        let _ = std::fs::remove_file(&record.path);
        total -= record.bytes;
        stats.over_cap += 1;
    }
    stats
}

/// The run id IS the file name, so it is held to a strict allowlist
/// (`^[A-Za-z0-9_-]{1,128}$`) before it touches a path: no separators, no
/// dots, no NUL — a run id can never name a file outside `root`.
fn record_path(root: &Path, run_id: &str) -> StorageResult<PathBuf> {
    let allowed = (1..=128).contains(&run_id.len())
        && run_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-');
    if !allowed {
        return Err(format!("run id {run_id:?} cannot name a run-result record").into());
    }
    Ok(root.join(format!("{run_id}.{FILE_EXTENSION}")))
}

pub(super) fn create_private_dir(root: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder.create(root)?;
    // The mode above applies only to a directory this call creates; one
    // that already existed (a restored backup, a manual mkdir) is tightened
    // here. Best effort: the files are 0600 either way, so a failure to
    // tighten must not cost the record.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;
    const RUN: &str = "run_7fe7a7ff-8ab5-4030-a14f-87b2b76a86fa";

    fn entry(seq: u64, payload: &str) -> RunResultEntry {
        RunResultEntry::now(seq, &format!("call-{seq}"), "inspect", true, payload)
    }

    fn set_modified(path: &Path, unix_seconds: i64) {
        let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(unix_seconds as u64);
        std::fs::File::options()
            .write(true)
            .open(path)
            .expect("open record")
            .set_modified(time)
            .expect("set mtime");
    }

    /// A record of `bytes` bytes for `run_id`, last appended to at `modified`.
    fn seed(root: &Path, run_id: &str, bytes: usize, modified: i64) -> PathBuf {
        std::fs::create_dir_all(root).expect("create root");
        let path = record_path(root, run_id).expect("valid run id");
        std::fs::write(&path, "x".repeat(bytes)).expect("write record");
        set_modified(&path, modified);
        path
    }

    fn live(run_ids: &[&str]) -> HashSet<String> {
        run_ids.iter().map(|id| id.to_string()).collect()
    }

    /// Every file under `dir`, recursively — proves a refused run id left
    /// nothing behind anywhere, not just nothing at the expected path.
    fn files_under(dir: &Path) -> Vec<PathBuf> {
        let mut found = Vec::new();
        for entry in std::fs::read_dir(dir).expect("read dir").flatten() {
            let path = entry.path();
            if path.is_dir() {
                found.extend(files_under(&path));
            } else {
                found.push(path);
            }
        }
        found
    }

    #[test]
    fn append_then_read_round_trips_entries_in_order() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("run_results");
        let awkward = "line one\nline \"two\"\r\n\ttabbed \\ back\u{0}slash — café 日本語 🚀";
        let first = entry(0, awkward);
        let second = RunResultEntry::now(1, "call-1", "shell", false, "error: boom");
        append_with(&root, RUN, &first).expect("first append");
        append_with(&root, RUN, &second).expect("second append");

        let entries = read_with(&root, RUN).expect("read");
        assert_eq!(entries, [first, second]);
        assert_eq!(entries[0].payload, awkward);
        assert_eq!(entries[0].payload_bytes, awkward.len() as u64);
        assert!(chrono::DateTime::parse_from_rfc3339(&entries[0].at).is_ok());

        // The documented line format, by its wire names.
        let text = std::fs::read_to_string(record_path(&root, RUN).unwrap()).unwrap();
        let line: serde_json::Value = serde_json::from_str(text.lines().nth(1).unwrap()).unwrap();
        assert_eq!(line["seq"], 1);
        assert_eq!(line["toolCallId"], "call-1");
        assert_eq!(line["toolName"], "shell");
        assert_eq!(line["success"], false);
        assert_eq!(line["payloadBytes"], 11);
        assert_eq!(line["payload"], "error: boom");

        assert!(read_with(&root, "run_never-recorded").unwrap().is_empty());
    }

    #[test]
    fn a_line_cut_short_by_a_crash_does_not_cost_the_lines_before_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().to_path_buf();
        append_with(&root, RUN, &entry(0, "first\nresult")).unwrap();
        append_with(&root, RUN, &entry(1, "second")).unwrap();

        let path = record_path(&root, RUN).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().count(), 2, "one complete line per append");
        assert!(text.ends_with('\n'));

        // A third append that died mid-write: half a line, no newline.
        let third = serde_json::to_string(&entry(2, "third")).unwrap();
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        file.write_all(&third.as_bytes()[..third.len() / 2])
            .unwrap();

        let entries = read_with(&root, RUN).expect("read");
        assert_eq!(
            entries.iter().map(|e| e.seq).collect::<Vec<_>>(),
            [0, 1],
            "the torn line is skipped, the complete ones survive"
        );
    }

    #[test]
    fn run_ids_that_could_leave_the_root_are_refused() {
        let outer = tempfile::tempdir().expect("tempdir");
        let root = outer.path().join("run_results");
        std::fs::create_dir_all(&root).unwrap();
        let too_long = "a".repeat(129);
        for run_id in [
            "",
            "..",
            ".",
            "../escape",
            "nested/run",
            "/absolute",
            "back\\slash",
            "nul\0byte",
            "dot.ted",
            "spa ce",
            "workmate-run:abc",
            too_long.as_str(),
        ] {
            assert!(
                append_with(&root, run_id, &entry(0, "payload")).is_err(),
                "append accepted run id {run_id:?}"
            );
            assert!(
                read_with(&root, run_id).is_err(),
                "read accepted run id {run_id:?}"
            );
        }
        assert_eq!(
            files_under(outer.path()),
            Vec::<PathBuf>::new(),
            "a refused run id must not create a file anywhere"
        );

        // The boundary itself is allowed.
        append_with(&root, &"a".repeat(128), &entry(0, "payload")).expect("128 chars is valid");
    }

    #[test]
    fn sweep_removes_expired_and_orphaned_records_and_nothing_else() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        let fresh = seed(root, "run_fresh", 10, NOW - 60);
        let at_limit = seed(root, "run_at-limit", 10, NOW - MAX_AGE_SECONDS);
        let expired = seed(root, "run_expired", 10, NOW - MAX_AGE_SECONDS - 1);
        let orphan = seed(root, "run_deleted-thread", 10, NOW - 60);
        // Not a record: the sweep must leave it alone.
        let stranger = root.join("notes.txt");
        std::fs::write(&stranger, "mine").unwrap();

        let stats = sweep(
            root,
            &live(&["run_fresh", "run_at-limit", "run_expired"]),
            NOW,
        );

        assert_eq!(
            stats,
            SweepStats {
                expired: 1,
                orphaned: 1,
                over_cap: 0
            }
        );
        assert!(fresh.exists());
        assert!(at_limit.exists(), "a live run at the age limit is kept");
        assert!(!expired.exists());
        assert!(!orphan.exists());
        assert!(stranger.exists());

        // A root that was never created is simply empty.
        assert_eq!(
            sweep(&root.join("missing"), &live(&[]), NOW),
            SweepStats::default()
        );
    }

    #[test]
    fn byte_cap_evicts_oldest_first_and_never_the_newest() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        let oldest = seed(root, "run_a", 40, NOW - 300);
        let middle = seed(root, "run_b", 40, NOW - 200);
        let newest = seed(root, "run_c", 40, NOW - 100);
        let all = live(&["run_a", "run_b", "run_c"]);

        // 120 bytes against a 100-byte cap: one eviction is enough.
        let stats = sweep_with_limits(root, &all, NOW, MAX_AGE_SECONDS, 100);
        assert_eq!(stats.over_cap, 1);
        assert!(!oldest.exists());
        assert!(middle.exists() && newest.exists());

        // Under the cap nothing moves.
        let stats = sweep_with_limits(root, &all, NOW, MAX_AGE_SECONDS, 100);
        assert_eq!(stats, SweepStats::default());

        // The chosen rule: a newest file that ALONE exceeds the cap stays.
        // Everything older goes; the age limit is what finally bounds it.
        let stats = sweep_with_limits(root, &all, NOW, MAX_AGE_SECONDS, 10);
        assert_eq!(stats.over_cap, 1);
        assert!(!middle.exists());
        assert!(newest.exists(), "the newest record survives the byte cap");
    }

    #[test]
    fn startup_sweep_takes_its_live_set_from_thread_runs() {
        let conn = Connection::open_in_memory().expect("open db");
        db::run_migrations(&conn).expect("migrations");
        // Only the run id matters here; skip seeding the thread and message
        // rows the foreign keys would otherwise demand.
        conn.pragma_update(None, "foreign_keys", "OFF").unwrap();
        conn.execute(
            "INSERT INTO thread_runs (id, thread_id, user_message_id, mode, status, started_at)
             VALUES ('run_live', 't', 'm', 'work', 'completed', '2026-01-01T00:00:00Z')",
            [],
        )
        .expect("insert run");

        let dir = tempfile::tempdir().expect("tempdir");
        let now = chrono::Utc::now().timestamp();
        let kept = seed(dir.path(), "run_live", 10, now - 60);
        let orphan = seed(dir.path(), "run_gone", 10, now - 60);

        let stats = sweep_with(&conn, dir.path(), now).expect("sweep");
        assert_eq!(stats.orphaned, 1);
        assert!(kept.exists());
        assert!(!orphan.exists());
    }

    #[cfg(unix)]
    #[test]
    fn records_are_private_to_the_user() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("run_results");
        append_with(&root, RUN, &entry(0, "payload")).unwrap();

        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&root), 0o700);
        assert_eq!(mode(&record_path(&root, RUN).unwrap()), 0o600);

        // A directory that already existed with wider permissions is
        // tightened by the next append.
        let existing = dir.path().join("restored_from_backup");
        std::fs::create_dir(&existing).unwrap();
        std::fs::set_permissions(&existing, std::fs::Permissions::from_mode(0o755)).unwrap();
        append_with(&existing, RUN, &entry(0, "payload")).unwrap();
        assert_eq!(mode(&existing), 0o700);
        assert_eq!(mode(&record_path(&existing, RUN).unwrap()), 0o600);
    }

    /// Neither side of the store acts through a symlink: an append refuses
    /// one planted at the record path, and the sweep neither removes nor
    /// counts a link or a directory that merely has a record's name.
    #[cfg(unix)]
    #[test]
    fn links_and_directories_named_like_records_are_left_alone() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("run_results");
        std::fs::create_dir_all(&root).unwrap();
        let outside = dir.path().join("outside.txt");
        std::fs::write(&outside, "not a record").unwrap();
        let link = record_path(&root, RUN).unwrap();
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        let directory = record_path(&root, "run_directory").unwrap();
        std::fs::create_dir(&directory).unwrap();

        assert!(
            append_with(&root, RUN, &entry(0, "payload")).is_err(),
            "append must not write through a symlink"
        );
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "not a record");

        // Both names are orphans by run id; a regular file would be removed.
        let stats = sweep(&root, &live(&[]), NOW);
        assert_eq!(stats, SweepStats::default());
        assert!(link.is_symlink());
        assert!(directory.is_dir());
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "not a record");
    }

    /// The loop resolves its root through `root()`. Inside a test harness
    /// `db::init` refuses to run, so this stays `None` and no test loop can
    /// record into the real app data directory by default. The stand-in
    /// app data dir lasts only as long as its guard.
    #[test]
    fn no_root_resolves_inside_a_test_harness() {
        assert_eq!(root(), None);
        let dir = tempfile::tempdir().expect("tempdir");
        {
            let _app_data = test_app_data_dir::set(dir.path());
            assert_eq!(root(), Some(dir.path().join("run_results")));
        }
        assert_eq!(root(), None);
    }
}
