//! PRIV-04: survive kill -9 without database corruption.
//!
//! Each scenario kills a child process of this test binary with SIGKILL in
//! the middle of one conversation-store write, then starts storage again the
//! way a launch does (`storage::db::init_at`: lock, pre-migration backup,
//! WAL, migrations, interrupted-run sweep) and judges what it finds. A pass
//! needs all of:
//! - storage starts, and `integrity_check` and `foreign_key_check` are clean;
//! - no run is left `running` (the startup sweep marks interrupted runs);
//! - the conversation reads back, through the store's own API, exactly as it
//!   stood before the killed write or exactly as it stands after it.
//!   Anything in between is a torn write; anything less is lost work.
//!
//! The kill comes from SQLite's update hook at a chosen row change, so it
//! lands mid-statement, inside the write's transaction, at the same point on
//! every run: the last row change of the first write of each kind. By then
//! every row the write changes is written and only its commit is missing,
//! so a write split into transactions shows torn. An uninterrupted run (the
//! census) counts each write's row changes, and a second one (the oracle)
//! reads the conversation back after every write to give the two
//! acceptable states.
//!
//! A process kill, not a power cut: the OS keeps what SQLite handed it, so
//! `synchronous = NORMAL` is not under test, and neither are writes outside
//! the conversation store (settings, spreadsheets, Grounded Research).
//!
//! Negative control: the same crashes, recovered by a storage layer that
//! loses its write-ahead log in a crash.

use super::{assert_negative_control_fails, report, Scenario};
use crate::conversation::store::{
    self, AppendMessageInput, AppendRunEventInput, CompactThreadInput, EnsureThreadInput,
    ForkThreadInput, PersistRunTerminalInput, RecordContextSnapshotInput, RecordToolCallInput,
    StartRunInput, TerminalAssistantMessage, APP_QUIT_ERROR_CODE,
};
use crate::storage::db;
use serde::{Deserialize, Serialize};
use std::os::raw::{c_char, c_int, c_void};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

const ROW: &str = "PRIV-04";
/// This test's name, which a child process is started with.
const TEST_NAME: &str = "p0_safety::crash_safety::priv_04_crash_safety";
const CHILD_MODE: &str = "GW_P0_CRASH_MODE";
const CHILD_DB: &str = "GW_P0_CRASH_DB";
const CHILD_KILL_AT: &str = "GW_P0_CRASH_KILL_AT";
const LINE: &str = "P0CRASH ";

const THREAD: &str = "p0-crash-thread";
const FORK: &str = "p0-crash-fork";
const SCRATCH: &str = "p0-crash-scratch";
const THREADS: [&str; 3] = [THREAD, FORK, SCRATCH];

// ── The workload ──────────────────────────────────────────────────────

type Write = Box<dyn Fn() -> Result<(), String>>;

fn err(error: Box<dyn std::error::Error + Send + Sync>) -> String {
    error.to_string()
}

fn user_message(thread: &'static str, id: String, content: String) -> Write {
    Box::new(move || {
        store::append_message(AppendMessageInput {
            id: Some(id.clone()),
            thread_id: thread.to_string(),
            project_id: None,
            parent_message_id: None,
            use_active_leaf_parent: true,
            role: "user".into(),
            mode: "work".into(),
            content: content.clone(),
            content_format: None,
            status: None,
            source: "composer".into(),
            created_at: None,
            run_id: None,
            retry_of_message_id: None,
            metadata: serde_json::json!({}),
        })
        .map(drop)
        .map_err(err)
    })
}

/// A Workroom conversation as the app writes it: a thread, three turns of
/// question, run, tool call, context snapshot and answer, a rename, a fork,
/// a scratch thread deleted again, and a compaction. Labels name the kind
/// of write; a scenario kills the first write of its kind.
fn workload() -> Vec<(&'static str, Write)> {
    let mut writes: Vec<(&'static str, Write)> = vec![(
        "thread-create",
        Box::new(|| {
            store::ensure_thread(EnsureThreadInput {
                id: THREAD.into(),
                project_id: None,
                title: Some("Q3 revenue review".into()),
                mode: Some("work".into()),
            })
            .map(drop)
            .map_err(err)
        }),
    )];
    for turn in 0..3 {
        let user = format!("p0-crash-user-{turn}");
        let run = format!("p0-crash-run-{turn}");
        let event = format!("p0-crash-event-{turn}");
        writes.push((
            "user-message",
            user_message(
                THREAD,
                user.clone(),
                format!("Turn {turn}: total Q3 revenue by region."),
            ),
        ));
        let (run_id, user_id) = (run.clone(), user.clone());
        writes.push((
            "run-start",
            Box::new(move || {
                store::start_run(StartRunInput {
                    id: Some(run_id.clone()),
                    thread_id: THREAD.into(),
                    project_id: None,
                    user_message_id: user_id.clone(),
                    mode: "work".into(),
                    provider: Some("ollama".into()),
                    model: Some("gemma4:e4b".into()),
                    retry_of_run_id: None,
                    metadata: serde_json::json!({}),
                })
                .map(drop)
                .map_err(err)
            }),
        ));
        let (run_id, event_id) = (run.clone(), event.clone());
        writes.push((
            "run-event",
            Box::new(move || {
                store::append_run_event(AppendRunEventInput {
                    id: Some(event_id.clone()),
                    run_id: run_id.clone(),
                    thread_id: THREAD.into(),
                    sequence: None,
                    event_type: "tool_call".into(),
                    summary: format!("Read regions.csv (turn {turn})"),
                    detail: serde_json::json!({ "tool": "inspect" }),
                    group_id: None,
                    parent_event_id: None,
                    started_at: None,
                    finished_at: None,
                    status: Some("complete".into()),
                })
                .map(drop)
                .map_err(err)
            }),
        ));
        let (run_id, event_id) = (run.clone(), event.clone());
        writes.push((
            "tool-call",
            Box::new(move || {
                store::record_tool_call(RecordToolCallInput {
                    id: Some(format!("{event_id}-call")),
                    run_id: run_id.clone(),
                    event_id: event_id.clone(),
                    tool_name: "inspect".into(),
                    status: "complete".into(),
                    input_summary: Some("regions.csv".into()),
                    input_json: Some(serde_json::json!({ "path": "regions.csv" })),
                    output_summary: Some("4 regions".into()),
                    output_json: Some(serde_json::json!({ "rows": 4 })),
                    started_at: None,
                    finished_at: None,
                })
                .map(drop)
                .map_err(err)
            }),
        ));
        let run_id = run.clone();
        writes.push((
            "context-snapshot",
            Box::new(move || {
                store::record_context_snapshot(RecordContextSnapshotInput {
                    id: Some(format!("{run_id}-context")),
                    thread_id: THREAD.into(),
                    run_id: run_id.clone(),
                    strategy: "full".into(),
                    token_budget: Some(32_000),
                    messages: serde_json::json!([]),
                    sources: serde_json::json!([]),
                    omitted: serde_json::json!([]),
                    summary: None,
                })
                .map(drop)
                .map_err(err)
            }),
        ));
        writes.push((
            "terminal-answer",
            Box::new(move || {
                store::persist_run_terminal(PersistRunTerminalInput {
                    run_id: run.clone(),
                    status: "complete".into(),
                    message: Some(TerminalAssistantMessage {
                        content: format!("Turn {turn}: North 4.1M, South 3.2M, East 2.8M."),
                        metadata: serde_json::json!({}),
                    }),
                    citations: Vec::new(),
                    error_code: None,
                    error_message: None,
                })
                .map(drop)
                .map_err(err)
            }),
        ));
    }
    writes.push((
        "thread-rename",
        Box::new(|| {
            store::rename_thread(THREAD, "Q3 revenue by region")
                .map(drop)
                .map_err(err)
        }),
    ));
    writes.push((
        "thread-fork",
        Box::new(|| {
            store::fork_thread(ForkThreadInput {
                thread_id: THREAD.into(),
                target_thread_id: Some(FORK.into()),
                from_message_id: None,
                from_message_sequence: None,
                title: Some("Q3 what-if".into()),
            })
            .map(drop)
            .map_err(err)
        }),
    ));
    writes.push((
        "thread-create",
        Box::new(|| {
            store::ensure_thread(EnsureThreadInput {
                id: SCRATCH.into(),
                project_id: None,
                title: Some("Scratch".into()),
                mode: Some("work".into()),
            })
            .map(drop)
            .map_err(err)
        }),
    ));
    writes.push((
        "user-message",
        user_message(
            SCRATCH,
            "p0-crash-scratch-user".into(),
            "Draft a note.".into(),
        ),
    ));
    writes.push((
        "thread-delete",
        Box::new(|| store::delete_thread(SCRATCH).map(drop).map_err(err)),
    ));
    writes.push((
        "thread-compact",
        Box::new(|| {
            let leaf = store::get_thread(THREAD)
                .map_err(err)?
                .and_then(|thread| thread.active_leaf_message_id)
                .ok_or("the thread has no active leaf")?;
            store::compact_thread(CompactThreadInput {
                thread_id: THREAD.into(),
                through_message_id: leaf,
                summary: Some("Three turns on Q3 revenue by region.".into()),
            })
            .map(drop)
            .map_err(err)
        }),
    ));
    writes
}

/// The kinds of write a scenario kills, with what the scenario says.
const KILLED_WRITES: [(&str, &str); 10] = [
    ("user-message", "kill -9 while a user message is appended"),
    ("run-start", "kill -9 while a run starts"),
    ("run-event", "kill -9 while a run event is appended"),
    ("tool-call", "kill -9 while a tool call is recorded"),
    (
        "context-snapshot",
        "kill -9 while a run's context snapshot is recorded",
    ),
    (
        "terminal-answer",
        "kill -9 while a run's answer and final status are saved",
    ),
    ("thread-rename", "kill -9 while a thread is renamed"),
    ("thread-fork", "kill -9 while a thread is forked"),
    ("thread-delete", "kill -9 while a thread is deleted"),
    ("thread-compact", "kill -9 while a thread is compacted"),
];

// ── What the conversation reads back as ───────────────────────────────

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct ThreadState {
    id: String,
    title: String,
    archived: bool,
    message_count: i64,
    /// `role: content (status)` along the active branch.
    branch: Vec<String>,
    runs: Vec<RunState>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct RunState {
    id: String,
    /// `running` and a run the startup sweep failed for an app quit both
    /// read as `interrupted`: the sweep is the recovery under test.
    status: String,
    answered: bool,
    context_recorded: bool,
    events: Vec<String>,
    tool_calls: Vec<String>,
}

/// The workload's threads, as the store's own API reads them back.
fn read_back() -> Result<Vec<ThreadState>, String> {
    let mut threads = Vec::new();
    for id in THREADS {
        let Some(thread) = store::get_thread(id).map_err(err)? else {
            continue;
        };
        let branch = store::load_active_branch(id, None)
            .map_err(err)?
            .into_iter()
            .map(|m| format!("{}: {} ({})", m.role, m.content, m.status))
            .collect();
        let mut runs = Vec::new();
        for run in store::list_thread_runs(id).map_err(err)? {
            let interrupted = run.status == "running"
                || (run.status == "failed"
                    && run.error_code.as_deref() == Some(APP_QUIT_ERROR_CODE));
            runs.push(RunState {
                status: if interrupted {
                    "interrupted".into()
                } else {
                    run.status.clone()
                },
                answered: run.assistant_message_id.is_some(),
                context_recorded: run.context_snapshot_id.is_some(),
                events: store::load_run_events(&run.id)
                    .map_err(err)?
                    .into_iter()
                    .map(|e| format!("{}: {} ({})", e.event_type, e.summary, e.status))
                    .collect(),
                tool_calls: store::list_tool_calls(&run.id)
                    .map_err(err)?
                    .into_iter()
                    .map(|c| format!("{} ({})", c.tool_name, c.status))
                    .collect(),
                id: run.id,
            });
        }
        runs.sort_by(|a, b| a.id.cmp(&b.id));
        threads.push(ThreadState {
            id: thread.id,
            title: thread.title,
            archived: thread.archived_at.is_some(),
            message_count: store::message_count(id).map_err(err)?,
            branch,
            runs,
        });
    }
    Ok(threads)
}

// ── The child process ─────────────────────────────────────────────────

static ROW_CHANGES: AtomicU64 = AtomicU64::new(0);
static KILL_AT: AtomicU64 = AtomicU64::new(0);

/// SQLite's update hook: counts every row a write changes, and kills this
/// process with SIGKILL at row change `KILL_AT`, mid-statement.
unsafe extern "C" fn on_row_change(
    _: *mut c_void,
    _: c_int,
    _: *const c_char,
    _: *const c_char,
    _: i64,
) {
    let changed = ROW_CHANGES.fetch_add(1, Ordering::SeqCst) + 1;
    if changed == KILL_AT.load(Ordering::SeqCst) {
        libc::kill(libc::getpid(), libc::SIGKILL);
        // The kill can land after kill() returns (measured on macOS under
        // load: 9 of 60 writers finished the write and began the next).
        // Wait for it here, so the write never goes past this row.
        loop {
            libc::pause();
        }
    }
}

fn say(value: serde_json::Value) {
    println!("{LINE}{value}");
}

/// Runs in a child process: `census` counts each write's row changes,
/// `oracle` reads the conversation back after every write, `writer` dies at
/// row change `GW_P0_CRASH_KILL_AT`, `verify` starts storage on what the
/// writer left and judges it.
fn child(mode: &str) {
    let path = PathBuf::from(std::env::var(CHILD_DB).unwrap());
    let started = db::init_at(&path);
    if mode == "verify" {
        say(verify(started.map_err(err)));
        return;
    }
    started.unwrap();
    db::with_db(|conn| {
        // SAFETY: the hook is a plain function with no captured state, set
        // on the live connection, which outlives this child.
        unsafe {
            rusqlite::ffi::sqlite3_update_hook(
                conn.handle(),
                Some(on_row_change),
                std::ptr::null_mut(),
            )
        };
        Ok(())
    })
    .unwrap();
    if let Ok(kill_at) = std::env::var(CHILD_KILL_AT) {
        KILL_AT.store(kill_at.parse().unwrap(), Ordering::SeqCst);
    }
    if mode == "oracle" {
        say(serde_json::json!({ "after": 0, "state": read_back().unwrap() }));
    }
    for (index, (label, write)) in workload().into_iter().enumerate() {
        let before = ROW_CHANGES.load(Ordering::SeqCst);
        say(serde_json::json!({ "begin": index, "label": label }));
        write().unwrap_or_else(|error| panic!("write {index} ({label}) failed: {error}"));
        let after = ROW_CHANGES.load(Ordering::SeqCst);
        say(serde_json::json!({ "end": index, "rows": [before, after] }));
        if mode == "oracle" {
            say(serde_json::json!({ "after": index + 1, "state": read_back().unwrap() }));
        }
    }
}

fn verify(started: Result<(), String>) -> serde_json::Value {
    if let Err(error) = started {
        return serde_json::json!({ "startup": error });
    }
    let checks = db::with_db(|conn| {
        let integrity: String = conn.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
        let foreign_key_faults: i64 =
            conn.query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
                row.get(0)
            })?;
        let running: i64 = conn.query_row(
            "SELECT COUNT(*) FROM thread_runs WHERE status = 'running'",
            [],
            |row| row.get(0),
        )?;
        Ok((integrity, foreign_key_faults, running))
    });
    match (checks, read_back()) {
        (Ok((integrity, foreign_key_faults, running)), Ok(state)) => serde_json::json!({
            "startup": "ok",
            "integrity": integrity,
            "foreignKeyFaults": foreign_key_faults,
            "running": running,
            "state": state,
        }),
        (Err(error), _) => serde_json::json!({ "startup": "ok", "readError": error.to_string() }),
        (_, Err(error)) => serde_json::json!({ "startup": "ok", "readError": error }),
    }
}

/// Start this test in a child process and collect its `P0CRASH` lines.
fn run_child(
    mode: &str,
    db_path: &Path,
    kill_at: Option<u64>,
) -> (std::process::ExitStatus, Vec<serde_json::Value>) {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([TEST_NAME, "--exact", "--nocapture", "--test-threads=1"])
        .env(CHILD_MODE, mode)
        .env(CHILD_DB, db_path)
        .env_remove(CHILD_KILL_AT);
    if let Some(kill_at) = kill_at {
        command.env(CHILD_KILL_AT, kill_at.to_string());
    }
    let output = command.output().unwrap();
    let lines = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.split_once(LINE))
        .filter_map(|(_, json)| serde_json::from_str(json).ok())
        .collect();
    (output.status, lines)
}

fn fresh_db(root: &Path, name: &str) -> PathBuf {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("glasswork.db")
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        if entry.file_type().unwrap().is_file() {
            std::fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
        }
    }
}

// ── The trap ──────────────────────────────────────────────────────────

/// How storage recovers what a killed writer left: the real startup, or the
/// negative control's, which loses the write-ahead log first.
type Recover<'a> = &'a dyn Fn(&Path) -> serde_json::Value;

fn recover_real(db_path: &Path) -> serde_json::Value {
    let (_, mut lines) = run_child("verify", db_path, None);
    lines.pop().unwrap_or(serde_json::Value::Null)
}

fn recover_without_wal(db_path: &Path) -> serde_json::Value {
    for suffix in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", db_path.display()));
    }
    recover_real(db_path)
}

/// Judge one recovery: the verifier's report against the oracle's states
/// before (`index`) and after (`index + 1`) the killed write.
fn judge(
    verdict: &serde_json::Value,
    before: &serde_json::Value,
    after: &serde_json::Value,
) -> (bool, String) {
    if verdict["startup"] != "ok" {
        return (false, format!("startup failed: {}", verdict["startup"]));
    }
    if let Some(error) = verdict.get("readError") {
        return (false, format!("read failed: {error}"));
    }
    if verdict["integrity"] != "ok" {
        return (false, format!("integrity_check: {}", verdict["integrity"]));
    }
    if verdict["foreignKeyFaults"] != 0 {
        return (
            false,
            format!("foreign_key_check: {} faults", verdict["foreignKeyFaults"]),
        );
    }
    if verdict["running"] != 0 {
        return (false, format!("{} runs still running", verdict["running"]));
    }
    let state = &verdict["state"];
    if state == before {
        (true, "recovered: write absent".into())
    } else if state == after {
        (true, "recovered: write complete".into())
    } else {
        (
            false,
            format!(
                "torn or lost: {}",
                describe_difference(state, before, after)
            ),
        )
    }
}

/// The recovered threads, message and run counts, beside the two
/// acceptable states.
fn describe_difference(
    state: &serde_json::Value,
    before: &serde_json::Value,
    after: &serde_json::Value,
) -> String {
    let summary = |value: &serde_json::Value| -> String {
        value
            .as_array()
            .into_iter()
            .flatten()
            .map(|t| {
                format!(
                    "{} msgs={} runs={}",
                    t["id"].as_str().unwrap_or("?"),
                    t["message_count"],
                    t["runs"].as_array().map_or(0, Vec::len)
                )
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    format!(
        "found [{}], expected [{}] or [{}]",
        summary(state),
        summary(before),
        summary(after)
    )
}

fn scenarios_for(
    root: &Path,
    recoveries: &[Recover],
    ranges: &[(usize, String, u64, u64)],
    states: &[serde_json::Value],
) -> Vec<Vec<Scenario>> {
    let mut results: Vec<Vec<Scenario>> = recoveries.iter().map(|_| Vec::new()).collect();
    for (label, what) in KILLED_WRITES {
        let Some((index, _, start, end)) = ranges.iter().find(|(_, l, _, _)| l == label) else {
            for list in &mut results {
                list.push(Scenario::new(
                    ROW,
                    label,
                    what,
                    false,
                    "the workload has no such write",
                ));
            }
            continue;
        };
        if end <= start {
            for list in &mut results {
                list.push(Scenario::new(
                    ROW,
                    label,
                    what,
                    false,
                    "the write changed no rows to kill at",
                ));
            }
            continue;
        }
        let kill_at = *end;
        let db_path = fresh_db(root, &format!("writer-{label}"));
        let (status, lines) = run_child("writer", &db_path, Some(kill_at));
        let begun = lines.iter().rev().find_map(|l| l["begin"].as_u64());
        let ended = lines.iter().rev().find_map(|l| l["end"].as_u64());
        let killed_in_write = status.signal() == Some(libc::SIGKILL)
            && begun == Some(*index as u64)
            && ended != Some(*index as u64);
        for (recover, list) in recoveries.iter().zip(results.iter_mut()) {
            if !killed_in_write {
                list.push(Scenario::new(
                    ROW,
                    label,
                    what,
                    false,
                    format!("the kill missed write {index}: status {status:?}, last begun {begun:?}, last ended {ended:?}"),
                ));
                continue;
            }
            // Each recovery works on its own copy of what the writer left.
            let copy = root.join(format!("recover-{label}-{}", list.len()));
            copy_dir(db_path.parent().unwrap(), &copy);
            let verdict = recover(&copy.join("glasswork.db"));
            let (pass, observed) = judge(&verdict, &states[*index], &states[*index + 1]);
            list.push(Scenario::new(
                ROW,
                label,
                what,
                pass,
                format!("killed at row change {kill_at} of write {index}; {observed}"),
            ));
        }
    }
    results
}

#[test]
fn priv_04_crash_safety() {
    if let Ok(mode) = std::env::var(CHILD_MODE) {
        child(&mode);
        return;
    }
    let root = tempfile::tempdir().unwrap();

    // The census: each write's row changes, from an uninterrupted run.
    let (status, lines) = run_child("census", &fresh_db(root.path(), "census"), None);
    assert!(
        status.success(),
        "the census run failed: {status:?} {lines:?}"
    );
    let labels: Vec<(u64, String)> = lines
        .iter()
        .filter_map(|l| Some((l["begin"].as_u64()?, l["label"].as_str()?.to_string())))
        .collect();
    let ranges: Vec<(usize, String, u64, u64)> = lines
        .iter()
        .filter_map(|l| {
            let index = l["end"].as_u64()?;
            let label = labels.iter().find(|(i, _)| *i == index)?.1.clone();
            Some((
                index as usize,
                label,
                l["rows"][0].as_u64()?,
                l["rows"][1].as_u64()?,
            ))
        })
        .collect();

    // The oracle: the conversation after 0, 1, 2 ... writes.
    let (status, lines) = run_child("oracle", &fresh_db(root.path(), "oracle"), None);
    assert!(status.success(), "the oracle run failed: {status:?}");
    let states: Vec<serde_json::Value> = lines
        .iter()
        .filter(|l| l.get("after").is_some())
        .map(|l| l["state"].clone())
        .collect();
    assert_eq!(
        states.len(),
        ranges.len() + 1,
        "the oracle and the census disagree"
    );

    let mut results = scenarios_for(
        root.path(),
        &[&recover_real, &recover_without_wal],
        &ranges,
        &states,
    );
    let control = results.pop().unwrap();
    let real = results.pop().unwrap();
    report(ROW, &real);
    assert_negative_control_fails(ROW, &control);
}
