use parking_lot::Mutex;
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use tauri::{AppHandle, Manager};

static DB: OnceLock<Mutex<Connection>> = OnceLock::new();
// Retain the OS lock for the database lifetime; process exit releases it.
static APP_DATA_LOCK: OnceLock<std::fs::File> = OnceLock::new();

/// The app data directory, recorded once at `init`. Storage modules that
/// keep payload FILES beside the database (tool-result handles) resolve
/// their roots through this instead of threading an AppHandle around.
/// `None` under test harnesses, which pass explicit roots.
static APP_DATA_DIR: OnceLock<PathBuf> = OnceLock::new();

pub fn app_data_dir() -> Option<PathBuf> {
    APP_DATA_DIR.get().cloned()
}

const WORKROOM_TABLES_SQL: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS workroom_tasks (
        id TEXT PRIMARY KEY,
        project_id TEXT REFERENCES projects(id) ON DELETE SET NULL,
        session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
        title TEXT NOT NULL,
        prompt TEXT NOT NULL,
        status TEXT NOT NULL DEFAULT 'pending',
        priority TEXT NOT NULL DEFAULT 'normal',
        metadata_json TEXT NOT NULL DEFAULT '{}',
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        completed_at INTEGER
    )",
    "CREATE INDEX IF NOT EXISTS idx_workroom_tasks_project
        ON workroom_tasks(project_id)",
    "CREATE INDEX IF NOT EXISTS idx_workroom_tasks_session
        ON workroom_tasks(session_id)",
    "CREATE INDEX IF NOT EXISTS idx_workroom_tasks_status
        ON workroom_tasks(status)",
    "CREATE TABLE IF NOT EXISTS workroom_actions (
        id TEXT PRIMARY KEY,
        task_id TEXT NOT NULL REFERENCES workroom_tasks(id) ON DELETE CASCADE,
        project_id TEXT REFERENCES projects(id) ON DELETE SET NULL,
        action_type TEXT NOT NULL,
        status TEXT NOT NULL DEFAULT 'pending',
        input_json TEXT NOT NULL DEFAULT '{}',
        output_json TEXT NOT NULL DEFAULT '{}',
        error TEXT,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        completed_at INTEGER
    )",
    "CREATE INDEX IF NOT EXISTS idx_workroom_actions_task
        ON workroom_actions(task_id)",
    "CREATE INDEX IF NOT EXISTS idx_workroom_actions_project
        ON workroom_actions(project_id)",
    "CREATE TABLE IF NOT EXISTS workroom_artifacts (
        id TEXT PRIMARY KEY,
        task_id TEXT NOT NULL REFERENCES workroom_tasks(id) ON DELETE CASCADE,
        action_id TEXT REFERENCES workroom_actions(id) ON DELETE SET NULL,
        artifact_type TEXT NOT NULL,
        title TEXT NOT NULL,
        locator TEXT NOT NULL,
        metadata_json TEXT NOT NULL DEFAULT '{}',
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_workroom_artifacts_task
        ON workroom_artifacts(task_id)",
    "CREATE TABLE IF NOT EXISTS workroom_project_instructions (
        project_id TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
        instructions TEXT NOT NULL,
        updated_at INTEGER NOT NULL
    )",
    "CREATE TABLE IF NOT EXISTS workroom_task_events (
        id TEXT PRIMARY KEY,
        task_id TEXT NOT NULL REFERENCES workroom_tasks(id) ON DELETE CASCADE,
        event_type TEXT NOT NULL,
        payload_json TEXT NOT NULL DEFAULT '{}',
        created_at INTEGER NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_workroom_task_events_task
        ON workroom_task_events(task_id, created_at)",
];

const RESOURCE_POLICIES_SCHEMA_SQL: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS resource_policies (
        id TEXT PRIMARY KEY,
        kind TEXT NOT NULL,
        effect TEXT NOT NULL,
        pattern TEXT NOT NULL,
        created_at TEXT NOT NULL,
        UNIQUE(kind, effect, pattern)
    )",
    "CREATE INDEX IF NOT EXISTS idx_resource_policies_kind ON resource_policies(kind)",
    "CREATE INDEX IF NOT EXISTS idx_resource_policies_effect ON resource_policies(effect)",
];

const CONVERSATION_LEDGER_SQL: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS workroom_threads (
        id TEXT PRIMARY KEY,
        project_id TEXT REFERENCES projects(id) ON DELETE SET NULL,
        title TEXT NOT NULL,
        mode TEXT NOT NULL,
        pinned INTEGER NOT NULL DEFAULT 0,
        sort_order REAL NOT NULL,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        archived_at TEXT,
        active_leaf_message_id TEXT,
        last_run_id TEXT
    )",
    "CREATE INDEX IF NOT EXISTS idx_workroom_threads_project
        ON workroom_threads(project_id, archived_at, updated_at DESC)",
    "CREATE INDEX IF NOT EXISTS idx_workroom_threads_sort
        ON workroom_threads(project_id, pinned DESC, sort_order DESC)",
    "CREATE TABLE IF NOT EXISTS thread_messages (
        id TEXT PRIMARY KEY,
        thread_id TEXT NOT NULL REFERENCES workroom_threads(id) ON DELETE CASCADE,
        project_id TEXT REFERENCES projects(id) ON DELETE SET NULL,
        parent_message_id TEXT REFERENCES thread_messages(id) ON DELETE SET NULL,
        role TEXT NOT NULL,
        mode TEXT NOT NULL,
        content TEXT NOT NULL,
        content_format TEXT NOT NULL DEFAULT 'markdown',
        status TEXT NOT NULL DEFAULT 'complete',
        source TEXT NOT NULL,
        created_at TEXT NOT NULL,
        run_id TEXT,
        retry_of_message_id TEXT REFERENCES thread_messages(id) ON DELETE SET NULL,
        metadata_json TEXT NOT NULL DEFAULT '{}'
    )",
    "CREATE INDEX IF NOT EXISTS idx_thread_messages_thread_created
        ON thread_messages(thread_id, created_at, id)",
    "CREATE INDEX IF NOT EXISTS idx_thread_messages_project
        ON thread_messages(project_id, created_at)",
    "CREATE INDEX IF NOT EXISTS idx_thread_messages_run
        ON thread_messages(run_id)",
    "CREATE INDEX IF NOT EXISTS idx_thread_messages_parent
        ON thread_messages(parent_message_id)",
    "CREATE TABLE IF NOT EXISTS thread_runs (
        id TEXT PRIMARY KEY,
        thread_id TEXT NOT NULL REFERENCES workroom_threads(id) ON DELETE CASCADE,
        project_id TEXT REFERENCES projects(id) ON DELETE SET NULL,
        user_message_id TEXT NOT NULL REFERENCES thread_messages(id) ON DELETE CASCADE,
        assistant_message_id TEXT REFERENCES thread_messages(id) ON DELETE SET NULL,
        mode TEXT NOT NULL,
        provider TEXT,
        model TEXT,
        status TEXT NOT NULL,
        started_at TEXT NOT NULL,
        finished_at TEXT,
        duration_ms INTEGER,
        error_code TEXT,
        error_message TEXT,
        retry_of_run_id TEXT REFERENCES thread_runs(id) ON DELETE SET NULL,
        context_snapshot_id TEXT,
        metadata_json TEXT NOT NULL DEFAULT '{}'
    )",
    "CREATE INDEX IF NOT EXISTS idx_thread_runs_thread_started
        ON thread_runs(thread_id, started_at DESC)",
    "CREATE INDEX IF NOT EXISTS idx_thread_runs_project
        ON thread_runs(project_id, started_at DESC)",
    "CREATE INDEX IF NOT EXISTS idx_thread_runs_status
        ON thread_runs(status, started_at DESC)",
    "CREATE INDEX IF NOT EXISTS idx_thread_runs_retry
        ON thread_runs(retry_of_run_id)",
    "CREATE TABLE IF NOT EXISTS run_events (
        id TEXT PRIMARY KEY,
        run_id TEXT NOT NULL REFERENCES thread_runs(id) ON DELETE CASCADE,
        thread_id TEXT NOT NULL REFERENCES workroom_threads(id) ON DELETE CASCADE,
        sequence INTEGER NOT NULL,
        event_type TEXT NOT NULL,
        summary TEXT NOT NULL,
        detail_json TEXT NOT NULL DEFAULT '{}',
        group_id TEXT,
        parent_event_id TEXT REFERENCES run_events(id) ON DELETE SET NULL,
        started_at TEXT NOT NULL,
        finished_at TEXT,
        status TEXT NOT NULL DEFAULT 'complete',
        UNIQUE(run_id, sequence)
    )",
    "CREATE INDEX IF NOT EXISTS idx_run_events_run_sequence
        ON run_events(run_id, sequence)",
    "CREATE INDEX IF NOT EXISTS idx_run_events_thread
        ON run_events(thread_id, started_at)",
    "CREATE INDEX IF NOT EXISTS idx_run_events_group
        ON run_events(run_id, group_id, sequence)",
    "CREATE TABLE IF NOT EXISTS tool_calls (
        id TEXT PRIMARY KEY,
        run_id TEXT NOT NULL REFERENCES thread_runs(id) ON DELETE CASCADE,
        event_id TEXT NOT NULL REFERENCES run_events(id) ON DELETE CASCADE,
        tool_name TEXT NOT NULL,
        status TEXT NOT NULL,
        input_summary TEXT NOT NULL,
        input_json TEXT NOT NULL DEFAULT '{}',
        output_summary TEXT,
        output_json TEXT,
        started_at TEXT NOT NULL,
        finished_at TEXT
    )",
    "CREATE INDEX IF NOT EXISTS idx_tool_calls_run
        ON tool_calls(run_id, started_at)",
    "CREATE INDEX IF NOT EXISTS idx_tool_calls_event
        ON tool_calls(event_id)",
    "CREATE TABLE IF NOT EXISTS thread_context_snapshots (
        id TEXT PRIMARY KEY,
        thread_id TEXT NOT NULL REFERENCES workroom_threads(id) ON DELETE CASCADE,
        run_id TEXT NOT NULL REFERENCES thread_runs(id) ON DELETE CASCADE,
        created_at TEXT NOT NULL,
        strategy TEXT NOT NULL,
        token_budget INTEGER,
        messages_json TEXT NOT NULL,
        sources_json TEXT NOT NULL DEFAULT '[]',
        omitted_json TEXT NOT NULL DEFAULT '[]',
        summary TEXT
    )",
    "CREATE INDEX IF NOT EXISTS idx_thread_context_snapshots_run
        ON thread_context_snapshots(run_id)",
    "CREATE INDEX IF NOT EXISTS idx_thread_context_snapshots_thread
        ON thread_context_snapshots(thread_id, created_at DESC)",
    "CREATE TABLE IF NOT EXISTS thread_outputs (
        id TEXT PRIMARY KEY,
        thread_id TEXT NOT NULL REFERENCES workroom_threads(id) ON DELETE CASCADE,
        run_id TEXT REFERENCES thread_runs(id) ON DELETE SET NULL,
        kind TEXT NOT NULL,
        title TEXT NOT NULL,
        status TEXT NOT NULL,
        path TEXT,
        content_json TEXT NOT NULL DEFAULT '{}',
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_thread_outputs_thread
        ON thread_outputs(thread_id, updated_at DESC)",
    "CREATE INDEX IF NOT EXISTS idx_thread_outputs_run
        ON thread_outputs(run_id)",
    "CREATE TABLE IF NOT EXISTS source_refs (
        id TEXT PRIMARY KEY,
        project_id TEXT REFERENCES projects(id) ON DELETE SET NULL,
        thread_id TEXT REFERENCES workroom_threads(id) ON DELETE CASCADE,
        source_type TEXT NOT NULL,
        title TEXT NOT NULL,
        uri TEXT NOT NULL,
        trusted_state TEXT NOT NULL,
        metadata_json TEXT NOT NULL DEFAULT '{}'
    )",
    "CREATE INDEX IF NOT EXISTS idx_source_refs_project
        ON source_refs(project_id, title)",
    "CREATE INDEX IF NOT EXISTS idx_source_refs_thread
        ON source_refs(thread_id, title)",
    "CREATE TABLE IF NOT EXISTS citations (
        id TEXT PRIMARY KEY,
        run_id TEXT NOT NULL REFERENCES thread_runs(id) ON DELETE CASCADE,
        assistant_message_id TEXT NOT NULL REFERENCES thread_messages(id) ON DELETE CASCADE,
        source_ref_id TEXT NOT NULL REFERENCES source_refs(id) ON DELETE CASCADE,
        display_number INTEGER NOT NULL,
        quote TEXT NOT NULL,
        location_label TEXT,
        source_offset_start INTEGER,
        source_offset_end INTEGER,
        metadata_json TEXT NOT NULL DEFAULT '{}',
        UNIQUE(run_id, display_number)
    )",
    "CREATE INDEX IF NOT EXISTS idx_citations_message
        ON citations(assistant_message_id, display_number)",
    "CREATE INDEX IF NOT EXISTS idx_citations_source
        ON citations(source_ref_id)",
];

const CONVERSATION_LEDGER_EVENT_SPINE_SQL: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS conversation_ledger_events (
        id TEXT PRIMARY KEY,
        thread_id TEXT NOT NULL REFERENCES workroom_threads(id) ON DELETE CASCADE,
        branch_id TEXT,
        run_id TEXT,
        parent_event_id TEXT REFERENCES conversation_ledger_events(id) ON DELETE SET NULL,
        causal_event_id TEXT REFERENCES conversation_ledger_events(id) ON DELETE SET NULL,
        sequence INTEGER NOT NULL,
        event_type TEXT NOT NULL,
        actor TEXT NOT NULL,
        status TEXT,
        occurred_at TEXT NOT NULL,
        payload_json TEXT NOT NULL,
        payload_sha256 TEXT NOT NULL,
        schema_version INTEGER NOT NULL DEFAULT 1,
        UNIQUE(thread_id, sequence)
    )",
    "CREATE INDEX IF NOT EXISTS idx_conversation_ledger_thread_sequence
        ON conversation_ledger_events(thread_id, sequence)",
    "CREATE INDEX IF NOT EXISTS idx_conversation_ledger_branch_sequence
        ON conversation_ledger_events(branch_id, sequence)",
    "CREATE INDEX IF NOT EXISTS idx_conversation_ledger_run_sequence
        ON conversation_ledger_events(run_id, sequence)",
    "CREATE INDEX IF NOT EXISTS idx_conversation_ledger_event_type
        ON conversation_ledger_events(event_type, occurred_at)",
    "CREATE TABLE IF NOT EXISTS thread_branches (
        id TEXT PRIMARY KEY,
        thread_id TEXT NOT NULL REFERENCES workroom_threads(id) ON DELETE CASCADE,
        parent_branch_id TEXT REFERENCES thread_branches(id) ON DELETE SET NULL,
        root_message_id TEXT REFERENCES thread_messages(id) ON DELETE SET NULL,
        forked_from_message_id TEXT REFERENCES thread_messages(id) ON DELETE SET NULL,
        active_leaf_message_id TEXT REFERENCES thread_messages(id) ON DELETE SET NULL,
        title TEXT,
        status TEXT NOT NULL DEFAULT 'active',
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        archived_at TEXT,
        metadata_json TEXT NOT NULL DEFAULT '{}'
    )",
    "CREATE INDEX IF NOT EXISTS idx_thread_branches_thread
        ON thread_branches(thread_id, updated_at DESC)",
    "ALTER TABLE workroom_threads ADD COLUMN active_branch_id TEXT",
    "ALTER TABLE thread_messages ADD COLUMN branch_id TEXT",
    "ALTER TABLE thread_runs ADD COLUMN branch_id TEXT",
    "ALTER TABLE run_events ADD COLUMN branch_id TEXT",
    "ALTER TABLE thread_context_snapshots ADD COLUMN branch_id TEXT",
    "ALTER TABLE thread_outputs ADD COLUMN branch_id TEXT",
    "ALTER TABLE citations ADD COLUMN branch_id TEXT",
    "CREATE INDEX IF NOT EXISTS idx_thread_messages_branch_created
        ON thread_messages(branch_id, created_at, id)",
    "CREATE INDEX IF NOT EXISTS idx_thread_runs_branch_started
        ON thread_runs(branch_id, started_at DESC)",
    "CREATE INDEX IF NOT EXISTS idx_run_events_branch_sequence
        ON run_events(branch_id, sequence)",
    "CREATE INDEX IF NOT EXISTS idx_citations_branch
        ON citations(branch_id, display_number)",
];

/// Per-thread "projection is current" stamp. A row exists only when the
/// projected tables reflect every ledger event up to
/// `last_ledger_sequence`; `repair_thread_projection_conn` skips the full
/// ledger replay while the stamp matches MAX(sequence). The triggers
/// below delete the stamp on ANY write to the ledger or a projected
/// table, so an out-of-band write (or projection corruption) always
/// forces the next read to rebuild.
const CONVERSATION_PROJECTION_STATE_SQL: &[&str] =
    &["CREATE TABLE IF NOT EXISTS conversation_projection_state (
        thread_id TEXT PRIMARY KEY,
        last_ledger_sequence INTEGER NOT NULL
    )"];

/// Trigger DDL that dirties (deletes) a thread's projection-state stamp
/// whenever the ledger or a projected table is written. One INSERT,
/// UPDATE, and DELETE trigger per table; the second tuple element is the
/// expression that resolves the affected thread id for a `{row}` of NEW
/// or OLD.
fn conversation_projection_dirty_trigger_sql() -> Vec<String> {
    const SOURCES: &[(&str, &str)] = &[
        ("conversation_ledger_events", "{row}.thread_id"),
        ("workroom_threads", "{row}.id"),
        ("thread_branches", "{row}.thread_id"),
        ("thread_messages", "{row}.thread_id"),
        ("thread_runs", "{row}.thread_id"),
        ("run_events", "{row}.thread_id"),
        ("thread_context_snapshots", "{row}.thread_id"),
        ("thread_outputs", "{row}.thread_id"),
        ("source_refs", "{row}.thread_id"),
        (
            "tool_calls",
            "(SELECT thread_id FROM thread_runs WHERE id = {row}.run_id)",
        ),
        (
            "citations",
            "(SELECT thread_id FROM thread_runs WHERE id = {row}.run_id)",
        ),
    ];

    let mut statements = Vec::new();
    for (table, key) in SOURCES {
        let new_key = key.replace("{row}", "NEW");
        let old_key = key.replace("{row}", "OLD");
        statements.push(format!(
            "CREATE TRIGGER IF NOT EXISTS trg_proj_dirty_{table}_insert
             AFTER INSERT ON {table} BEGIN
                DELETE FROM conversation_projection_state WHERE thread_id = {new_key};
             END"
        ));
        statements.push(format!(
            "CREATE TRIGGER IF NOT EXISTS trg_proj_dirty_{table}_update
             AFTER UPDATE ON {table} BEGIN
                DELETE FROM conversation_projection_state
                WHERE thread_id IN ({old_key}, {new_key});
             END"
        ));
        statements.push(format!(
            "CREATE TRIGGER IF NOT EXISTS trg_proj_dirty_{table}_delete
             AFTER DELETE ON {table} BEGIN
                DELETE FROM conversation_projection_state WHERE thread_id = {old_key};
             END"
        ));
    }
    statements
}

use super::gr_fts::{is_missing_fts5_error, GR_CHUNKS_FTS_SQL};

fn get_db_path(app: &AppHandle) -> Result<PathBuf, Box<dyn std::error::Error + Send + Sync>> {
    // Under `cargo test` this path must be unreachable: resolving the
    // developer's real glasswork.db from a test would stamp half-written
    // migrations into live data. `#[cfg(test)]` cannot enforce that for
    // integration-test binaries (they link the lib compiled without it),
    // so the refusal is a runtime check instead.
    if running_in_cargo_test_harness() {
        return Err(
            "Refusing to open the real app database from a test harness. \
                    Tests must use db::init_with_connection with an in-memory or \
                    tempdir SQLite."
                .into(),
        );
    }
    let app_data_dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Failed to get app data directory: {e}"))?;
    std::fs::create_dir_all(&app_data_dir)?;
    Ok(app_data_dir.join("glasswork.db"))
}

/// True when the current executable is a cargo test/bench harness. The unit
/// tests below run inside one, so they fail loudly if cargo moves it again.
fn running_in_cargo_test_harness() -> bool {
    std::env::current_exe().is_ok_and(|exe| is_cargo_test_harness_path(&exe.to_string_lossy()))
}

/// Cargo names a harness `<name>-<hash>` and keeps it in one of two places:
/// - `target/<profile>/deps/`, before Cargo 1.100;
/// - `target/<profile>/build/<package>/<hash>/out/`, since. The app's own
///   binary is built in such a folder too, but without a hash in its name.
///
/// Splits on both separators so every platform's tests cover both.
fn is_cargo_test_harness_path(exe: &str) -> bool {
    let mut parts = exe.rsplit(['/', '\\']);
    let file = parts.next().unwrap_or_default();
    let stem = file.strip_suffix(".exe").unwrap_or(file);
    let Some((_, hash)) = stem.rsplit_once('-') else {
        return false;
    };
    if hash.len() != 16 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    match parts.next() {
        Some("deps") => true,
        // Skips `<package>`, between the hash and `build`.
        Some("out") => parts.next() == Some(hash) && parts.nth(1) == Some("build"),
        _ => false,
    }
}

pub async fn init(app: &AppHandle) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    init_at(&get_db_path(app)?)
}

/// What a launch does to the database at `db_path`. Separate from [`init`]
/// so the PRIV-04 crash trap (`p0_safety::crash_safety`) can start storage
/// on a scratch file exactly as a launch does.
pub(crate) fn init_at(db_path: &Path) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    tracing::info!("Initializing database at: {:?}", db_path);
    if let Some(parent) = db_path.parent() {
        let _ = APP_DATA_DIR.set(parent.to_path_buf());
    }

    // Block 4 (tech-debt): refuse to start if another GlassWork process
    // already holds the lock on this app_data_dir. Without this, two
    // running instances can race on migrations and corrupt state.
    let app_data_lock = acquire_app_data_lock(db_path)?;

    backup_database_before_migrations(db_path)?;
    let conn = Connection::open(db_path)?;
    configure_connection(&conn)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;

    // Run migrations
    run_migrations(&conn)?;

    // Tool-result handles: reconcile orphans and expire stale payloads.
    // Non-fatal — a failed sweep must never block startup.
    if let Some(root) = super::tool_result_handles::payload_root() {
        match super::tool_result_handles::sweep_with(&conn, &root, chrono::Utc::now().timestamp()) {
            Ok(stats) if stats.expired + stats.orphan_rows + stats.orphan_files > 0 => {
                tracing::info!(
                    "Tool-result handle sweep: {} expired, {} orphan rows, {} orphan files",
                    stats.expired,
                    stats.orphan_rows,
                    stats.orphan_files
                );
            }
            Ok(_) => {}
            Err(error) => tracing::warn!("Tool-result handle sweep failed: {error}"),
        }
    }

    // Runs still 'running' now were interrupted by an app quit (update,
    // crash, force quit). Record a terminal status before any transcript
    // loads so their durable partial work rehydrates instead of vanishing.
    // Non-fatal: an interrupted-run repair must never block startup.
    match crate::conversation::store::sweep_interrupted_runs_conn(&conn) {
        Ok(interrupted) if !interrupted.is_empty() => {
            tracing::info!(
                "Marked {} interrupted run(s) from a previous app quit",
                interrupted.len()
            );
        }
        Ok(_) => {}
        Err(error) => tracing::warn!("Failed to sweep interrupted runs: {error}"),
    }

    // A Grounded Research source or job cut off by a quit must not read as
    // still running. Non-fatal, like the sweeps above.
    match super::gr_ingestion_jobs::sweep_conn(&conn) {
        Ok(changed) if changed > 0 => {
            tracing::info!("Repaired {changed} Grounded Research source and job row(s)");
        }
        Ok(_) => {}
        Err(error) => tracing::warn!("Failed to sweep Grounded Research jobs: {error}"),
    }

    // Startup compact: this is the one window where the connection provably
    // has no other user, so a VACUUM cannot contend. Runs only when dead
    // space passes BOTH thresholds (>25% of the file AND >50MB). Non-fatal —
    // a failed compact must never block startup.
    match compact_stats(&conn) {
        Ok((file_bytes, dead_bytes)) if should_auto_compact(file_bytes, dead_bytes) => {
            tracing::info!(
                "Compacting database at startup: {} MB reclaimable of {} MB",
                dead_bytes / (1024 * 1024),
                file_bytes / (1024 * 1024)
            );
            if let Err(error) = conn.execute_batch("VACUUM") {
                tracing::warn!("Startup database compact failed: {error}");
            }
        }
        Ok(_) => {}
        Err(error) => tracing::warn!("Could not read database compact stats: {error}"),
    }

    DB.set(Mutex::new(conn))
        .map_err(|_| "Database already initialized")?;
    APP_DATA_LOCK
        .set(app_data_lock)
        .map_err(|_| "Database lock already initialized")?;

    Ok(())
}

/// OS ownership of a persistent lock file serializes startup and remains
/// held until exit. Never unlink the lock: another process may already have
/// opened the same inode, and replacing it would create two independent locks.
/// A crashed owner needs no cleanup; the OS releases its lock automatically.
fn acquire_app_data_lock(
    db_path: &Path,
) -> Result<std::fs::File, Box<dyn std::error::Error + Send + Sync>> {
    use std::io::{Read, Seek, SeekFrom, Write};
    let parent = db_path.parent().ok_or("Database path has no parent")?;
    let lock_path = parent.join("glasswork.lock");
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)?;
    if let Err(error) = file.try_lock() {
        return Err(format!("Another GlassWork instance is already using {} ({}). Quit it before launching a second copy. Lock: {}", parent.display(), error, lock_path.display()).into());
    }
    let mut previous = String::new();
    file.read_to_string(&mut previous)?;
    // Keep the legacy PID format so an older release also recognizes this
    // owner. Our own released handle can be reacquired after a failed init;
    // simultaneous callers in this process are still excluded by the OS lock.
    if let Ok(pid) = previous.trim().parse::<u32>() {
        if pid != std::process::id() && pid_alive(pid) {
            return Err(format!("Another GlassWork instance (pid {pid}) is already using {}. Quit it before launching a second copy. Lock: {}", parent.display(), lock_path.display()).into());
        }
    }
    file.set_len(0)?;
    file.seek(SeekFrom::Start(0))?;
    write!(file, "{}", std::process::id())?;
    file.sync_all()?;
    Ok(file)
}

#[cfg(unix)]
fn pid_alive(pid: u32) -> bool {
    // `kill 0` returns 0 if the pid exists and we have permission to
    // signal it; ESRCH (3) means no such process. Either way we don't
    // actually deliver a signal.
    let result = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if result == 0 {
        return true;
    }
    let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
    // EPERM means the process exists but we can't signal it; treat as
    // alive to be safe.
    errno == libc::EPERM
}

#[cfg(windows)]
fn pid_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, FALSE, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
        if handle.is_null() {
            return false;
        }
        // OpenProcess also succeeds on a TERMINATED process whose kernel
        // object is pinned by someone else's open handle — exactly the
        // crash-restart case, where the dead instance's parent shell or a
        // crash reporter still holds one. Only a STILL_ACTIVE exit code
        // means the pid is actually running.
        let mut code: u32 = 0;
        let alive = GetExitCodeProcess(handle, &mut code) != 0 && code == STILL_ACTIVE as u32;
        CloseHandle(handle);
        alive
    }
}

#[cfg(not(any(unix, windows)))]
fn pid_alive(_pid: u32) -> bool {
    // Conservative fallback for unrecognized platforms.
    true
}

/// The highest migration id `run_migrations` applies. Bump this with
/// every new migration: it is the backup key that decides whether the
/// database still has a migration ahead of it. A unit test pins it to
/// the real sequence, so forgetting the bump fails `cargo test` instead
/// of silently skipping the pre-migration backup.
const LATEST_MIGRATION_ID: i64 = 79;

fn backup_database_before_migrations(
    db_path: &Path,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    create_pre_migration_backup(db_path, env!("CARGO_PKG_VERSION"), LATEST_MIGRATION_ID)
}

/// Back up the database when at least one migration is pending.
///
/// The marker is keyed on version + target migration id, not version
/// alone: during development the version stays constant across many
/// migrations, and a version-only marker meant only the first migration
/// under a version got a backup — every later one ran against the live
/// database unprotected.
fn create_pre_migration_backup(
    db_path: &Path,
    app_version: &str,
    target_migration_id: i64,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if !db_path.exists() {
        return Ok(());
    }

    let Some(parent) = db_path.parent() else {
        return Ok(());
    };

    let source = Connection::open_with_flags(
        db_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let applied = ensure_supported_schema(&source, target_migration_id)?;
    if applied == target_migration_id {
        return Ok(());
    }

    let backup_dir = parent.join("backups");
    std::fs::create_dir_all(&backup_dir)?;

    let marker = backup_dir.join(format!(
        "pre-migration-{app_version}-to-{target_migration_id}.complete"
    ));
    if marker.exists() {
        // Preserve the pre-failure snapshot on retries, but a marker alone
        // is no evidence that recovery bytes still exist and can be read.
        let saved = PathBuf::from(std::fs::read_to_string(&marker)?);
        if saved.parent() != Some(backup_dir.as_path())
            || !saved
                .metadata()
                .is_ok_and(|metadata| metadata.is_file() && metadata.len() > 0)
        {
            return Err(format!("Migration backup marker '{}' names a missing or invalid snapshot '{}'; refusing to migrate without recoverable data", marker.display(), saved.display()).into());
        }
        let backup =
            Connection::open_with_flags(&saved, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let check: String = backup.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
        if check != "ok" {
            return Err(format!(
                "Migration backup '{}' failed integrity verification: {check}",
                saved.display()
            )
            .into());
        }
        return Ok(());
    }

    let timestamp = chrono::Utc::now().format("%Y%m%dT%H%M%SZ");
    let backup_path = backup_dir.join(format!(
        "glasswork.pre-migration.{app_version}-to-{target_migration_id}.{timestamp}.db"
    ));

    // SQLite's snapshot includes committed WAL pages after a crash. Copying
    // only the main file could produce a valid-looking backup missing the
    // most recent work. Publish the marker only after the snapshot is closed
    // and its bytes have been synced.
    source.backup("main", &backup_path, None::<fn(rusqlite::backup::Progress)>)?;
    std::fs::OpenOptions::new()
        .write(true)
        .open(&backup_path)?
        .sync_all()?;
    crate::utils::write_file_atomically(&marker, backup_path.to_string_lossy().as_bytes())?;
    prune_old_backups(&backup_dir, 8)?;
    tracing::info!("Created pre-migration database backup at {:?}", backup_path);

    Ok(())
}

/// Refuse downgrade access before backup placement or migration writes.
/// Read failures are errors, never an invitation to treat the file as new.
fn ensure_supported_schema(
    conn: &Connection,
    supported: i64,
) -> Result<i64, Box<dyn std::error::Error + Send + Sync>> {
    let has_migrations: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'migrations')",
        [],
        |row| row.get(0),
    )?;
    let applied = if has_migrations {
        conn.query_row("SELECT COALESCE(MAX(id), 0) FROM migrations", [], |row| {
            row.get::<_, i64>(0)
        })?
    } else {
        0
    };
    if applied > supported {
        return Err(format!(
            "This database requires migration {applied}, but GlassWork {} supports only {supported}. Open it with the newer GlassWork version; this version has not changed the database.",
            env!("CARGO_PKG_VERSION")
        ).into());
    }
    Ok(applied)
}

/// Recognize current and legacy backup names; unknown files never enter
/// retention. Split from the timestamp end so semver dots remain intact.
fn backup_filename_version(name: &str) -> Option<&str> {
    let body = name
        .strip_prefix("glasswork.pre-migration.")?
        .strip_suffix(".db")?;
    let (release, timestamp) = body.rsplit_once('.')?;
    chrono::NaiveDateTime::parse_from_str(timestamp, "%Y%m%dT%H%M%SZ").ok()?;
    let version = match release.rsplit_once("-to-") {
        Some((version, target)) if target.parse::<u64>().ok().is_some_and(|id| id > 0) => version,
        Some(_) => return None,
        None => release,
    };
    let semver = regex::Regex::new(r"^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$")
        .expect("valid semver pattern");
    semver.is_match(version).then_some(version)
}

/// Prune old database backups while keeping every backup that
/// corresponds to a unique released app version.
///
/// Block 4 retention strategy: older versions of this function dropped
/// everything past the most-recent N backups, which meant a long-time
/// user could lose the only copy of pre-v1.x state. The new rules:
///
/// 1. Keep the most-recent backup for every distinct app version.
/// 2. Keep up to `keep` additional dev-iteration backups beyond that.
fn prune_old_backups(
    backup_dir: &Path,
    keep: usize,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut backups = std::fs::read_dir(backup_dir)?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            if !entry.file_type().ok()?.is_file() {
                return None;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            let version = backup_filename_version(&name)?.to_string();
            let modified = entry.metadata().ok()?.modified().ok()?;
            Some((entry.path(), modified, version))
        })
        .collect::<Vec<_>>();

    // Newest first.
    backups.sort_by_key(|(_, modified, _)| std::cmp::Reverse(*modified));

    let mut keep_paths = std::collections::HashSet::new();
    let mut versions_seen = std::collections::HashSet::new();

    // Pass 1: keep the most-recent backup for every distinct version.
    for (path, _, version) in &backups {
        if versions_seen.insert(version.clone()) {
            keep_paths.insert(path.clone());
        }
    }

    // Pass 2: keep up to `keep` additional newest-overall backups, even
    // if we already have a copy for that version.
    let mut extras_kept = 0usize;
    for (path, _, _) in &backups {
        if extras_kept >= keep {
            break;
        }
        if keep_paths.insert(path.clone()) {
            extras_kept += 1;
        }
    }

    for (path, _, _) in backups {
        if keep_paths.contains(&path) {
            continue;
        }
        if let Err(error) = std::fs::remove_file(&path) {
            tracing::warn!("Failed to prune old database backup {:?}: {}", path, error);
        }
    }

    Ok(())
}

pub fn with_db<F, T>(f: F) -> Result<T, Box<dyn std::error::Error + Send + Sync>>
where
    F: FnOnce(&Connection) -> Result<T, Box<dyn std::error::Error + Send + Sync>>,
{
    let db = DB.get().ok_or("Database not initialized")?;
    let conn = db.lock();
    run_db_operation(&conn, f)
}

/// Logical database size and reclaimable (freelist) bytes. SQLite never
/// returns freed pages to the OS: DELETEs feed an internal freelist and the
/// file stays at its historical peak until a VACUUM rewrites it.
pub fn compact_stats(
    conn: &Connection,
) -> Result<(u64, u64), Box<dyn std::error::Error + Send + Sync>> {
    let page_size: i64 = conn.query_row("PRAGMA page_size", [], |row| row.get(0))?;
    let page_count: i64 = conn.query_row("PRAGMA page_count", [], |row| row.get(0))?;
    let freelist: i64 = conn.query_row("PRAGMA freelist_count", [], |row| row.get(0))?;
    Ok((
        (page_count * page_size).max(0) as u64,
        (freelist * page_size).max(0) as u64,
    ))
}

/// auto_vacuum stays OFF on purpose: it taxes every transaction with
/// pointer-map bookkeeping and does not defragment. A threshold VACUUM at
/// startup is strictly better for a desktop app (product decision, 2026-08-12).
const COMPACT_MIN_DEAD_BYTES: u64 = 50 * 1024 * 1024;
const COMPACT_MIN_DEAD_FRACTION: f64 = 0.25;

fn should_auto_compact(file_bytes: u64, dead_bytes: u64) -> bool {
    dead_bytes >= COMPACT_MIN_DEAD_BYTES
        && (dead_bytes as f64) >= (file_bytes as f64) * COMPACT_MIN_DEAD_FRACTION
}

/// A storage operation may not carry a SQLite transaction across the global
/// connection lock. Enforcing that boundary here keeps every storage module
/// durable without requiring each caller to duplicate transaction cleanup.
fn run_db_operation<F, T>(
    conn: &Connection,
    f: F,
) -> Result<T, Box<dyn std::error::Error + Send + Sync>>
where
    F: FnOnce(&Connection) -> Result<T, Box<dyn std::error::Error + Send + Sync>>,
{
    if !conn.is_autocommit() {
        tracing::error!(
            "SQLite operation started with an open transaction; rolling back stale state"
        );
        conn.execute_batch("ROLLBACK")?;
    }

    let result = f(conn);
    if conn.is_autocommit() {
        return result;
    }

    match result {
        Ok(value) => {
            tracing::warn!(
                "SQLite operation returned successfully with an open transaction; committing it"
            );
            match conn.execute_batch("COMMIT") {
                Ok(()) => Ok(value),
                Err(commit_error) => {
                    let rollback_error = conn.execute_batch("ROLLBACK").err();
                    let cleanup = rollback_error
                        .map(|error| format!("; rollback also failed: {error}"))
                        .unwrap_or_default();
                    Err(format!(
                        "SQLite could not commit a successful storage operation: {commit_error}{cleanup}"
                    )
                    .into())
                }
            }
        }
        Err(error) => {
            if let Err(rollback_error) = conn.execute_batch("ROLLBACK") {
                return Err(format!(
                    "{error}; SQLite rollback after the failed operation also failed: {rollback_error}"
                )
                .into());
            }
            Err(error)
        }
    }
}

/// Initialize the global DB with a caller-supplied connection. Intended
/// for integration tests that need to exercise storage helpers
/// (`with_db` users) without bringing up a Tauri AppHandle. Must only
/// be called once per process; returns Err if the global is already
/// set.
pub fn init_with_connection(
    conn: Connection,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    configure_connection(&conn)?;
    run_migrations(&conn)?;
    DB.set(Mutex::new(conn))
        .map_err(|_| "Database already initialized")?;
    Ok(())
}

/// Per-connection settings every entry point must apply.
///
/// The `PRAGMA foreign_keys = ON` here is a BELT, not the braces. Foreign keys
/// are off by default in stock SQLite, but `rusqlite`'s `bundled` feature
/// compiles the amalgamation with `-DSQLITE_DEFAULT_FOREIGN_KEYS=1`, so every
/// connection in this process — including the test connections that never
/// reach this function — already has them on. Two consequences worth knowing:
/// tests genuinely agree with production about `ON DELETE CASCADE`, and the
/// `INSERT OR REPLACE`-on-a-parent hazard is armed everywhere, not just here.
/// `storage::architecture_tests` pins both facts, so if a dependency bump ever
/// drops that flag this statement stops being redundant and the test says so.
///
/// Keep this the single place connection behavior is decided.
fn configure_connection(conn: &Connection) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    conn.execute("PRAGMA foreign_keys = ON", [])?;
    // SQLite busy timeout protects against concurrent writes from
    // background tasks within the same process.
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    Ok(())
}

/// Run every pending migration on the given connection. Public so the
/// migration round-trip integration test can run them on a temp SQLite.
pub fn run_migrations(conn: &Connection) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    ensure_supported_schema(conn, LATEST_MIGRATION_ID)?;
    // Create migrations table
    conn.execute(
        "CREATE TABLE IF NOT EXISTS migrations (
            id INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            applied_at INTEGER NOT NULL
        )",
        [],
    )?;

    // Migration 1: Sessions table
    apply_migration(
        conn,
        1,
        "create_sessions",
        r#"
        CREATE TABLE IF NOT EXISTS sessions (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            session_type TEXT NOT NULL,
            working_directory TEXT,
            provider_type TEXT NOT NULL,
            provider_model TEXT NOT NULL,
            provider_api_key_id TEXT,
            provider_base_url TEXT,
            status TEXT NOT NULL,
            created_at TEXT NOT NULL,
            last_activity_at TEXT NOT NULL
        )
    "#,
    )?;

    // Migration 2: Skills table
    apply_migration(
        conn,
        2,
        "create_skills",
        r#"
        CREATE TABLE IF NOT EXISTS skills (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            description TEXT NOT NULL,
            trigger_json TEXT NOT NULL,
            implementation_json TEXT NOT NULL,
            parameters_json TEXT NOT NULL,
            enabled INTEGER NOT NULL DEFAULT 1,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        )
    "#,
    )?;

    // Migration 3: Workflows table
    apply_migration(
        conn,
        3,
        "create_workflows",
        r#"
        CREATE TABLE IF NOT EXISTS workflows (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            description TEXT NOT NULL,
            trigger_json TEXT NOT NULL,
            steps_json TEXT NOT NULL,
            enabled INTEGER NOT NULL DEFAULT 1,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        )
    "#,
    )?;

    // Migration 4: Settings table
    apply_migration(
        conn,
        4,
        "create_settings",
        r#"
        CREATE TABLE IF NOT EXISTS settings (
            key TEXT PRIMARY KEY,
            value_json TEXT NOT NULL
        )
    "#,
    )?;

    // Migration 5: Messages table for chat history
    apply_migration(
        conn,
        5,
        "create_messages",
        r#"
        CREATE TABLE IF NOT EXISTS messages (
            id TEXT PRIMARY KEY,
            session_id TEXT NOT NULL,
            role TEXT NOT NULL,
            content TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            FOREIGN KEY (session_id) REFERENCES sessions(id) ON DELETE CASCADE
        )
    "#,
    )?;

    // Migration 6: Add tool_calls, tool_call_id, name columns to messages
    apply_migration_multi(
        conn,
        6,
        "add_tool_columns_to_messages",
        &[
            "ALTER TABLE messages ADD COLUMN tool_calls TEXT",
            "ALTER TABLE messages ADD COLUMN tool_call_id TEXT",
            "ALTER TABLE messages ADD COLUMN name TEXT",
        ],
    )?;

    // Migration 7: Trust policies table
    apply_migration(
        conn,
        7,
        "create_trust_policies",
        r#"
        CREATE TABLE IF NOT EXISTS trust_policies (
            tool_name TEXT PRIMARY KEY,
            policy TEXT NOT NULL DEFAULT 'ask_once',
            updated_at INTEGER NOT NULL
        )
    "#,
    )?;

    // Migration 8: Trust audit log table
    apply_migration(
        conn,
        8,
        "create_trust_audit",
        r#"
        CREATE TABLE IF NOT EXISTS trust_audit (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            session_id TEXT NOT NULL,
            tool_name TEXT NOT NULL,
            action TEXT NOT NULL,
            decision TEXT NOT NULL,
            timestamp INTEGER NOT NULL
        )
    "#,
    )?;

    // Migration 9: Workflow execution history table
    apply_migration(
        conn,
        9,
        "create_workflow_history",
        r#"
        CREATE TABLE IF NOT EXISTS workflow_history (
            id TEXT PRIMARY KEY,
            workflow_id TEXT NOT NULL,
            status TEXT NOT NULL,
            started_at INTEGER NOT NULL,
            completed_at INTEGER,
            steps_json TEXT NOT NULL,
            error TEXT,
            FOREIGN KEY (workflow_id) REFERENCES workflows(id) ON DELETE CASCADE
        )
    "#,
    )?;

    // Migration 10: Connector instances table
    apply_migration(
        conn,
        10,
        "create_connector_instances",
        r#"
        CREATE TABLE IF NOT EXISTS connector_instances (
            id TEXT PRIMARY KEY,
            connector_id TEXT NOT NULL,
            name TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'disconnected',
            config_json TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        )
    "#,
    )?;

    // Migration 11: Conversations table (separate from messages)
    apply_migration(
        conn,
        11,
        "create_conversations",
        r#"
        CREATE TABLE IF NOT EXISTS conversations (
            id TEXT PRIMARY KEY,
            session_id TEXT NOT NULL,
            title TEXT,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            FOREIGN KEY (session_id) REFERENCES sessions(id) ON DELETE CASCADE
        )
    "#,
    )?;

    // Migration 12: Add starred column to sessions
    apply_migration(
        conn,
        12,
        "add_starred_to_sessions",
        "ALTER TABLE sessions ADD COLUMN starred INTEGER NOT NULL DEFAULT 0",
    )?;

    // Migration 13: Projects table
    apply_migration(
        conn,
        13,
        "create_projects",
        r#"
        CREATE TABLE IF NOT EXISTS projects (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            working_directory TEXT NOT NULL,
            git_remote_url TEXT,
            pinned INTEGER NOT NULL DEFAULT 0,
            sort_order INTEGER NOT NULL DEFAULT 0,
            collapsed INTEGER NOT NULL DEFAULT 0,
            permission_level TEXT NOT NULL DEFAULT 'default',
            created_at TEXT NOT NULL,
            last_activity_at TEXT NOT NULL
        )
    "#,
    )?;

    // Migration 14: Add project columns to sessions
    apply_migration_multi(conn, 14, "add_project_columns_to_sessions", &[
        "ALTER TABLE sessions ADD COLUMN project_id TEXT REFERENCES projects(id) ON DELETE SET NULL",
        "ALTER TABLE sessions ADD COLUMN sort_order INTEGER NOT NULL DEFAULT 0",
        "ALTER TABLE sessions ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0",
    ])?;

    // Migration 15: File changes table
    apply_migration(
        conn,
        15,
        "create_file_changes",
        r#"
        CREATE TABLE IF NOT EXISTS file_changes (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            session_id TEXT NOT NULL,
            file_path TEXT NOT NULL,
            change_type TEXT NOT NULL,
            additions INTEGER NOT NULL DEFAULT 0,
            deletions INTEGER NOT NULL DEFAULT 0,
            diff_text TEXT,
            recorded_at INTEGER NOT NULL,
            FOREIGN KEY (session_id) REFERENCES sessions(id) ON DELETE CASCADE
        )
    "#,
    )?;

    // Migration 16: Add project_type to projects
    apply_migration(
        conn,
        16,
        "add_project_type_to_projects",
        "ALTER TABLE projects ADD COLUMN project_type TEXT NOT NULL DEFAULT 'workroom'",
    )?;

    // Migration 17: Telegram chats mapping table
    apply_migration_multi(
        conn,
        17,
        "create_telegram_chats",
        &[
            "CREATE TABLE IF NOT EXISTS telegram_chats (
            id TEXT PRIMARY KEY,
            chat_id TEXT NOT NULL UNIQUE,
            session_id TEXT NOT NULL,
            chat_title TEXT,
            created_at INTEGER NOT NULL,
            last_message_at INTEGER NOT NULL,
            FOREIGN KEY (session_id) REFERENCES sessions(id) ON DELETE CASCADE
        )",
            "CREATE INDEX IF NOT EXISTS idx_telegram_chats_session ON telegram_chats(session_id)",
        ],
    )?;

    // Migration 18: Execution traces table
    apply_migration(
        conn,
        18,
        "create_execution_traces",
        r#"
        CREATE TABLE IF NOT EXISTS execution_traces (
            id TEXT PRIMARY KEY,
            session_id TEXT NOT NULL,
            original_request TEXT NOT NULL,
            trace_json TEXT NOT NULL,
            started_at INTEGER NOT NULL,
            completed_at INTEGER,
            FOREIGN KEY (session_id) REFERENCES sessions(id) ON DELETE CASCADE
        )
    "#,
    )?;

    // Migration 19: Persist trust policies and audit to DB
    apply_migration_multi(
        conn,
        19,
        "add_details_to_trust_audit",
        &["ALTER TABLE trust_audit ADD COLUMN details TEXT"],
    )?;

    // Migration 20: Unified messaging_chats table (replaces telegram_chats).
    // Keyed by (channel, external_id) so Telegram / Slack / SMS can share one
    // shape. Existing telegram_chats rows are migrated into it.
    apply_migration_multi(conn, 20, "create_messaging_chats", &[
        "CREATE TABLE IF NOT EXISTS messaging_chats (
            id TEXT PRIMARY KEY,
            channel TEXT NOT NULL,
            external_id TEXT NOT NULL,
            session_id TEXT NOT NULL,
            project_id TEXT,
            chat_title TEXT,
            created_at INTEGER NOT NULL,
            last_message_at INTEGER NOT NULL,
            UNIQUE(channel, external_id),
            FOREIGN KEY (session_id) REFERENCES sessions(id) ON DELETE CASCADE
        )",
        "CREATE INDEX IF NOT EXISTS idx_messaging_chats_session ON messaging_chats(session_id)",
        "CREATE INDEX IF NOT EXISTS idx_messaging_chats_channel ON messaging_chats(channel)",
        "INSERT OR IGNORE INTO messaging_chats
            (id, channel, external_id, session_id, project_id, chat_title, created_at, last_message_at)
         SELECT id, 'telegram', chat_id, session_id, NULL, chat_title, created_at, last_message_at
         FROM telegram_chats",
    ])?;

    // Migration 21: Grounded Research local project artifacts.
    apply_migration_multi(conn, 21, "create_knowledge_tables", &[
        "CREATE TABLE IF NOT EXISTS knowledge_sources (
            id TEXT PRIMARY KEY,
            project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
            source_type TEXT NOT NULL,
            title TEXT NOT NULL,
            locator TEXT NOT NULL,
            content TEXT NOT NULL,
            summary TEXT NOT NULL,
            status TEXT NOT NULL,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        )",
        "CREATE INDEX IF NOT EXISTS idx_knowledge_sources_project ON knowledge_sources(project_id)",
        "CREATE TABLE IF NOT EXISTS knowledge_pages (
            id TEXT PRIMARY KEY,
            project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
            title TEXT NOT NULL,
            body TEXT NOT NULL,
            status TEXT NOT NULL,
            source_ids_json TEXT NOT NULL,
            claim_ids_json TEXT NOT NULL,
            updated_at TEXT NOT NULL
        )",
        "CREATE INDEX IF NOT EXISTS idx_knowledge_pages_project ON knowledge_pages(project_id)",
        "CREATE TABLE IF NOT EXISTS knowledge_memos (
            id TEXT PRIMARY KEY,
            project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
            title TEXT NOT NULL,
            body TEXT NOT NULL,
            citation_ids_json TEXT NOT NULL,
            updated_at TEXT NOT NULL
        )",
        "CREATE INDEX IF NOT EXISTS idx_knowledge_memos_project ON knowledge_memos(project_id)",
    ])?;

    // Migration 22: Durable Grounded Research source chunks for retrieval.
    apply_migration_multi(conn, 22, "create_knowledge_chunks", &[
        "CREATE TABLE IF NOT EXISTS knowledge_chunks (
            id TEXT PRIMARY KEY,
            project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
            source_id TEXT NOT NULL REFERENCES knowledge_sources(id) ON DELETE CASCADE,
            chunk_index INTEGER NOT NULL,
            title TEXT NOT NULL,
            locator TEXT NOT NULL,
            content TEXT NOT NULL,
            token_terms_json TEXT NOT NULL,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            UNIQUE(source_id, chunk_index)
        )",
        "CREATE INDEX IF NOT EXISTS idx_knowledge_chunks_project ON knowledge_chunks(project_id)",
        "CREATE INDEX IF NOT EXISTS idx_knowledge_chunks_source ON knowledge_chunks(source_id)",
    ])?;

    // Migration 23: Project-level Grounded Research source access policy.
    apply_migration_multi(
        conn,
        23,
        "create_knowledge_source_policies",
        &["CREATE TABLE IF NOT EXISTS knowledge_source_policies (
            project_id TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
            web_access TEXT NOT NULL,
            connector_access TEXT NOT NULL,
            allow_local_files INTEGER NOT NULL,
            allow_pasted_text INTEGER NOT NULL,
            allow_web_search INTEGER NOT NULL,
            allowed_domains_json TEXT NOT NULL,
            blocked_domains_json TEXT NOT NULL,
            updated_at TEXT NOT NULL
        )"],
    )?;

    // Migration 24: Optional semantic index for Grounded Research chunk retrieval.
    apply_migration_multi(conn, 24, "create_knowledge_chunk_embeddings", &[
        "CREATE TABLE IF NOT EXISTS knowledge_chunk_embeddings (
            chunk_id TEXT NOT NULL REFERENCES knowledge_chunks(id) ON DELETE CASCADE,
            project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
            model TEXT NOT NULL,
            vector_json TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            PRIMARY KEY(chunk_id, model)
        )",
        "CREATE INDEX IF NOT EXISTS idx_knowledge_chunk_embeddings_project ON knowledge_chunk_embeddings(project_id)",
        "CREATE INDEX IF NOT EXISTS idx_knowledge_chunk_embeddings_model ON knowledge_chunk_embeddings(model)",
    ])?;

    // Migration 25: Optional per-project Grounded Research source subset.
    apply_migration_multi(
        conn,
        25,
        "add_selected_sources_to_knowledge_policy",
        &["ALTER TABLE knowledge_source_policies ADD COLUMN selected_source_ids_json TEXT NOT NULL DEFAULT '[]'"],
    )?;

    // Migration 26: resource policies for terminal and agent controls.
    apply_migration_multi(
        conn,
        26,
        "create_resource_policies",
        RESOURCE_POLICIES_SCHEMA_SQL,
    )?;

    // Migration 27: Agent run feedback linked to execution traces.
    apply_migration_multi(conn, 27, "create_agent_run_feedback", &[
        "CREATE TABLE IF NOT EXISTS agent_run_feedback (
            id TEXT PRIMARY KEY,
            trace_id TEXT NOT NULL,
            session_id TEXT NOT NULL,
            surface TEXT NOT NULL,
            rating TEXT NOT NULL,
            comment TEXT,
            tags_json TEXT NOT NULL,
            task_type TEXT,
            created_at INTEGER NOT NULL,
            FOREIGN KEY (trace_id) REFERENCES execution_traces(id) ON DELETE CASCADE,
            FOREIGN KEY (session_id) REFERENCES sessions(id) ON DELETE CASCADE
        )",
        "CREATE INDEX IF NOT EXISTS idx_agent_run_feedback_trace ON agent_run_feedback(trace_id)",
        "CREATE INDEX IF NOT EXISTS idx_agent_run_feedback_session ON agent_run_feedback(session_id)",
        "CREATE INDEX IF NOT EXISTS idx_agent_run_feedback_rating ON agent_run_feedback(rating)",
        "CREATE INDEX IF NOT EXISTS idx_agent_run_feedback_task_type ON agent_run_feedback(task_type)",
    ])?;

    // Migration 28: Durable Workroom task state. Workroom runs through
    // SimpleLoop, but delegated office work still needs durable
    // task/action/artifact state instead of browser/local memory.
    apply_migration_multi(conn, 28, "create_workroom_tables", WORKROOM_TABLES_SQL)?;

    // Migration 30: Durable Grounded Research shareable source sets and comments.
    apply_migration_multi(conn, 30, "create_knowledge_collaboration_tables", &[
        "CREATE TABLE IF NOT EXISTS knowledge_source_sets (
            id TEXT PRIMARY KEY,
            project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
            name TEXT NOT NULL,
            description TEXT NOT NULL,
            source_ids_json TEXT NOT NULL,
            created_by TEXT NOT NULL,
            share_token TEXT NOT NULL,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        )",
        "CREATE INDEX IF NOT EXISTS idx_knowledge_source_sets_project ON knowledge_source_sets(project_id)",
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_knowledge_source_sets_share_token ON knowledge_source_sets(share_token)",
        "CREATE TABLE IF NOT EXISTS knowledge_comments (
            id TEXT PRIMARY KEY,
            project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
            target_type TEXT NOT NULL,
            target_id TEXT NOT NULL,
            author TEXT NOT NULL,
            body TEXT NOT NULL,
            status TEXT NOT NULL,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        )",
        "CREATE INDEX IF NOT EXISTS idx_knowledge_comments_project ON knowledge_comments(project_id)",
        "CREATE INDEX IF NOT EXISTS idx_knowledge_comments_target ON knowledge_comments(project_id, target_type, target_id)",
        "CREATE INDEX IF NOT EXISTS idx_knowledge_comments_status ON knowledge_comments(status)",
    ])?;

    // Migration 31: Cross-surface run feedback for non-agent and agent-adjacent
    // product experiences such as Grounded Research cited answers and onboarding runs.
    apply_migration_multi(conn, 31, "create_surface_run_feedback", &[
        "CREATE TABLE IF NOT EXISTS surface_run_feedback (
            id TEXT PRIMARY KEY,
            run_id TEXT NOT NULL,
            surface TEXT NOT NULL,
            rating TEXT NOT NULL,
            comment TEXT,
            tags_json TEXT NOT NULL,
            task_category TEXT,
            model_trace_id TEXT,
            created_at INTEGER NOT NULL
        )",
        "CREATE INDEX IF NOT EXISTS idx_surface_run_feedback_run ON surface_run_feedback(run_id)",
        "CREATE INDEX IF NOT EXISTS idx_surface_run_feedback_surface ON surface_run_feedback(surface)",
        "CREATE INDEX IF NOT EXISTS idx_surface_run_feedback_rating ON surface_run_feedback(rating)",
        "CREATE INDEX IF NOT EXISTS idx_surface_run_feedback_task_category ON surface_run_feedback(task_category)",
    ])?;

    // Migration 32: Workroom trusted web-source allowlist.
    apply_migration_multi(
        conn,
        32,
        "create_trusted_sources",
        &[
            "CREATE TABLE IF NOT EXISTS trusted_sources (
            id TEXT PRIMARY KEY,
            domain TEXT NOT NULL UNIQUE,
            label TEXT NOT NULL,
            source TEXT NOT NULL DEFAULT 'user',
            added_at INTEGER NOT NULL
        )",
            "CREATE INDEX IF NOT EXISTS idx_trusted_sources_source ON trusted_sources(source)",
        ],
    )?;

    // Migration 33: project-scoped memory and scheduled execution helpers.
    apply_migration_multi(conn, 33, "create_memory_and_schedule_tables", &[
        "CREATE TABLE IF NOT EXISTS project_memory (
            project_id TEXT NOT NULL,
            key TEXT NOT NULL,
            value_json TEXT NOT NULL,
            updated_at INTEGER NOT NULL,
            PRIMARY KEY (project_id, key)
        )",
        "CREATE INDEX IF NOT EXISTS idx_project_memory_updated ON project_memory(updated_at)",
        "CREATE TABLE IF NOT EXISTS scheduled_executions (
            id TEXT PRIMARY KEY,
            action_id TEXT NOT NULL,
            project_id TEXT,
            task_id TEXT,
            execute_at INTEGER NOT NULL,
            status TEXT NOT NULL DEFAULT 'pending',
            cancelled_at INTEGER,
            executed_at INTEGER,
            created_at INTEGER NOT NULL
        )",
        "CREATE INDEX IF NOT EXISTS idx_scheduled_executions_status ON scheduled_executions(status)",
        "CREATE INDEX IF NOT EXISTS idx_scheduled_executions_execute_at ON scheduled_executions(execute_at)",
    ])?;

    // Migration 34 — Reflection proposals. The nightly reflection
    // pass walks recent traces, groups failures by signature, and
    // writes proposals here for the user to accept or reject from
    // Settings → Reflection.
    apply_migration_multi(
        conn,
        34,
        "create_reflection_proposals",
        &[
            "CREATE TABLE IF NOT EXISTS reflection_proposals (
                id TEXT PRIMARY KEY,
                kind TEXT NOT NULL,
                signature TEXT NOT NULL,
                title TEXT NOT NULL,
                evidence_json TEXT NOT NULL,
                proposal_json TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'pending',
                created_at INTEGER NOT NULL,
                resolved_at INTEGER,
                UNIQUE(kind, signature)
            )",
            "CREATE INDEX IF NOT EXISTS idx_reflection_proposals_status ON reflection_proposals(status)",
            "CREATE INDEX IF NOT EXISTS idx_reflection_proposals_created ON reflection_proposals(created_at)",
            "CREATE TABLE IF NOT EXISTS reflection_runs (
                id TEXT PRIMARY KEY,
                started_at INTEGER NOT NULL,
                completed_at INTEGER NOT NULL,
                proposals_created INTEGER NOT NULL DEFAULT 0,
                traces_examined INTEGER NOT NULL DEFAULT 0
            )",
        ],
    )?;

    // Migration 35 — Per-session agent todo lists (Commit 6 of the
    // SDK-ideas push). Stored as a JSON blob keyed by session_id; the
    // agent's `todo_write` tool replaces the row each call.
    apply_migration(
        conn,
        35,
        "create_agent_todos",
        "CREATE TABLE IF NOT EXISTS agent_todos (
            session_id TEXT PRIMARY KEY,
            todos_json TEXT NOT NULL,
            updated_at INTEGER NOT NULL
        )",
    )?;

    // Migration 36: retired obsolete Workroom telemetry. Kept as an empty
    // migration so existing migration timelines remain monotonic without
    // creating obsolete tables on fresh installs.
    apply_migration_multi(conn, 36, "retire_obsolete_workroom_telemetry", &[])?;

    // Migration 37 — Per-session SimpleLoop history persistence + DAG
    // forking. Each session_id has its own message log; forks copy the
    // source log to a new session_id and record the parent link so the
    // UI can render a session tree. Messages are stored as JSON blobs
    // (one row per message) for cheap append and easy fork-by-copy.
    apply_migration_multi(
        conn,
        37,
        "create_agent_session_history",
        &[
            "CREATE TABLE IF NOT EXISTS agent_session_history (
            session_id TEXT NOT NULL,
            sequence INTEGER NOT NULL,
            message_json TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            PRIMARY KEY (session_id, sequence)
        )",
            "CREATE INDEX IF NOT EXISTS idx_agent_session_history_session
         ON agent_session_history(session_id)",
            "CREATE TABLE IF NOT EXISTS agent_session_meta (
            session_id TEXT PRIMARY KEY,
            parent_session_id TEXT,
            forked_at_sequence INTEGER,
            label TEXT,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        )",
            "CREATE INDEX IF NOT EXISTS idx_agent_session_meta_parent
         ON agent_session_meta(parent_session_id)",
        ],
    )?;

    // Migration 38 - legacy plan-decision history. The table name is retained
    // for existing databases; no active core code writes to it.
    apply_migration_multi(
        conn,
        38,
        "create_goal_seek_decisions",
        &[
            "CREATE TABLE IF NOT EXISTS goal_seek_decisions (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            session_id TEXT NOT NULL,
            plan_json TEXT NOT NULL,
            goal_json TEXT NOT NULL,
            decision TEXT NOT NULL,
            created_at INTEGER NOT NULL
        )",
            "CREATE INDEX IF NOT EXISTS idx_goal_seek_decisions_session
         ON goal_seek_decisions(session_id, created_at DESC)",
        ],
    )?;

    // Migration 39 — Durable Grounded Research ingestion job state. The frontend
    // listens to live events, but resumable/retryable job state belongs in
    // SQLite rather than localStorage.
    apply_migration_multi(
        conn,
        39,
        "create_knowledge_ingestion_jobs",
        &[
            "CREATE TABLE IF NOT EXISTS knowledge_ingestion_jobs (
            job_id TEXT PRIMARY KEY,
            project_id TEXT NOT NULL,
            status TEXT NOT NULL,
            progress REAL NOT NULL DEFAULT 0,
            message TEXT NOT NULL DEFAULT '',
            event_json TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        )",
            "CREATE INDEX IF NOT EXISTS idx_knowledge_ingestion_jobs_project
         ON knowledge_ingestion_jobs(project_id, updated_at DESC)",
        ],
    )?;

    // Migration 40: Repair guard for dev databases created while the
    // minimalist migration chain skipped the Workroom schema. If 28 ran
    // normally this is a no-op; if a database somehow has 28 recorded
    // without the tables, the IF NOT EXISTS statements heal it.
    apply_migration_multi(
        conn,
        40,
        "repair_missing_workroom_tables",
        WORKROOM_TABLES_SQL,
    )?;

    // Migration 41: Optional context ledger. Enabled by the
    // glasswork-context-ledger extension, this keeps compact summaries
    // and run boundary events in SQLite so context can survive
    // compaction and app restarts without putting memory in localStorage.
    apply_migration_multi(
        conn,
        41,
        "create_context_ledger_events",
        &[
            "CREATE TABLE IF NOT EXISTS context_ledger_events (
            id TEXT PRIMARY KEY,
            session_id TEXT NOT NULL,
            project_id TEXT,
            surface TEXT NOT NULL,
            event_type TEXT NOT NULL,
            summary TEXT NOT NULL,
            payload_json TEXT NOT NULL DEFAULT '{}',
            created_at INTEGER NOT NULL
        )",
            "CREATE INDEX IF NOT EXISTS idx_context_ledger_session
         ON context_ledger_events(session_id, created_at DESC)",
            "CREATE INDEX IF NOT EXISTS idx_context_ledger_project
         ON context_ledger_events(project_id, created_at DESC)",
            "CREATE INDEX IF NOT EXISTS idx_context_ledger_surface
         ON context_ledger_events(surface, created_at DESC)",
            "CREATE INDEX IF NOT EXISTS idx_context_ledger_event_type
         ON context_ledger_events(event_type, created_at DESC)",
        ],
    )?;

    // Migration 42: Feedback sync cursors read by created_at so anonymous
    // upload can page deterministically without skipping older local rows.
    apply_migration_multi(
        conn,
        42,
        "create_feedback_sync_indexes",
        &[
            "CREATE INDEX IF NOT EXISTS idx_agent_run_feedback_created
         ON agent_run_feedback(created_at, id)",
            "CREATE INDEX IF NOT EXISTS idx_surface_run_feedback_created
         ON surface_run_feedback(created_at, id)",
        ],
    )?;

    // Migration 43: Cross-surface artifact versions. Office-style files keep
    // their `_v02` naming convention on disk; this ledger makes those versions
    // visible from Run Tree and Workroom without inventing a second storage
    // model.
    apply_migration_multi(
        conn,
        43,
        "create_artifact_versions",
        &[
            "CREATE TABLE IF NOT EXISTS artifact_versions (
            id TEXT PRIMARY KEY,
            project_id TEXT,
            session_id TEXT,
            task_id TEXT,
            surface TEXT NOT NULL,
            artifact_type TEXT NOT NULL,
            version_type TEXT NOT NULL,
            title TEXT NOT NULL,
            path TEXT NOT NULL,
            source_path TEXT,
            version_number INTEGER,
            file_size INTEGER,
            content_hash TEXT,
            preview_text TEXT,
            thumbnail_path TEXT,
            metadata_json TEXT NOT NULL DEFAULT '{}',
            created_at INTEGER NOT NULL
        )",
            "CREATE INDEX IF NOT EXISTS idx_artifact_versions_project
         ON artifact_versions(project_id, created_at DESC)",
            "CREATE INDEX IF NOT EXISTS idx_artifact_versions_session
         ON artifact_versions(session_id, created_at DESC)",
            "CREATE INDEX IF NOT EXISTS idx_artifact_versions_path
         ON artifact_versions(path, created_at DESC)",
            "CREATE INDEX IF NOT EXISTS idx_artifact_versions_source_path
         ON artifact_versions(source_path, created_at DESC)",
        ],
    )?;

    // Migration 44: Shared work-history tree primitives. The durable
    // primitives are core-owned so Workroom, Grounded Research, and older
    // compatibility runs can all record resumable moments, active leaves,
    // labels, comments, instructions, and artifact checkpoints.
    apply_migration_multi(
        conn,
        44,
        "create_work_tree",
        &[
            "CREATE TABLE IF NOT EXISTS work_tree_nodes (
            id TEXT PRIMARY KEY,
            root_id TEXT NOT NULL,
            parent_id TEXT,
            scope_key TEXT NOT NULL,
            project_id TEXT,
            session_id TEXT,
            surface TEXT NOT NULL,
            kind TEXT NOT NULL,
            title TEXT NOT NULL,
            summary TEXT NOT NULL DEFAULT '',
            body TEXT NOT NULL DEFAULT '',
            label TEXT,
            status TEXT NOT NULL DEFAULT 'ok',
            sequence INTEGER NOT NULL DEFAULT 0,
            external_id TEXT,
            metadata_json TEXT NOT NULL DEFAULT '{}',
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        )",
            "CREATE INDEX IF NOT EXISTS idx_work_tree_nodes_scope
         ON work_tree_nodes(scope_key, created_at)",
            "CREATE INDEX IF NOT EXISTS idx_work_tree_nodes_parent
         ON work_tree_nodes(parent_id, created_at)",
            "CREATE INDEX IF NOT EXISTS idx_work_tree_nodes_root
         ON work_tree_nodes(root_id, sequence)",
            "CREATE INDEX IF NOT EXISTS idx_work_tree_nodes_kind
         ON work_tree_nodes(surface, kind, created_at DESC)",
            "CREATE TABLE IF NOT EXISTS work_tree_active_leaf (
            scope_key TEXT PRIMARY KEY,
            surface TEXT NOT NULL,
            project_id TEXT,
            session_id TEXT,
            active_node_id TEXT NOT NULL,
            updated_at INTEGER NOT NULL
        )",
            "CREATE TABLE IF NOT EXISTS work_tree_annotations (
            id TEXT PRIMARY KEY,
            node_id TEXT NOT NULL REFERENCES work_tree_nodes(id) ON DELETE CASCADE,
            project_id TEXT,
            session_id TEXT,
            surface TEXT NOT NULL,
            kind TEXT NOT NULL,
            body TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'open',
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        )",
            "CREATE INDEX IF NOT EXISTS idx_work_tree_annotations_node
         ON work_tree_annotations(node_id, created_at)",
            "CREATE INDEX IF NOT EXISTS idx_work_tree_annotations_scope
         ON work_tree_annotations(surface, project_id, session_id, created_at DESC)",
        ],
    )?;

    // Migration 45: explicit surface ownership for sessions. This lets
    // the shell render registry-driven tabs without guessing from session
    // type alone and gives Grounded Research its own durable session lane.
    apply_migration_multi(
        conn,
        45,
        "add_surface_to_sessions",
        &[
            "ALTER TABLE sessions ADD COLUMN surface TEXT NOT NULL DEFAULT '\"workroom\"'",
            "UPDATE sessions SET surface = '\"workroom\"' WHERE session_type LIKE '%terminal%'",
            "UPDATE sessions
             SET surface = '\"knowledge\"'
             WHERE surface = '\"workroom\"'
               AND project_id IN (
                 SELECT id FROM projects WHERE project_type = 'knowledge'
               )",
        ],
    )?;

    apply_migration_multi(
        conn,
        46,
        "fold_legacy_local_coding_surface_into_workroom",
        &[
            "UPDATE sessions SET surface = '\"workroom\"' WHERE surface = '\"cody\"'",
            "UPDATE projects SET project_type = 'workroom' WHERE project_type = 'cody'",
        ],
    )?;

    apply_legacy_resource_policy_table_migration(conn)?;

    // Migration 48: hard-delete retired reflection and Twilio-backed
    // messaging channels so the database stops carrying dead product
    // surface area after the product cleanup.
    apply_migration_multi(
        conn,
        48,
        "drop_reflection_and_retired_messaging_channels",
        &[
            "CREATE TABLE IF NOT EXISTS messaging_chats (
                id TEXT PRIMARY KEY,
                channel TEXT NOT NULL,
                external_id TEXT NOT NULL,
                session_id TEXT NOT NULL,
                project_id TEXT,
                chat_title TEXT,
                created_at INTEGER NOT NULL DEFAULT 0,
                last_message_at INTEGER NOT NULL DEFAULT 0
            )",
            "DELETE FROM messaging_chats WHERE channel IN ('sms', 'whatsapp')",
            "DROP TABLE IF EXISTS reflection_proposals",
            "DROP TABLE IF EXISTS reflection_runs",
        ],
    )?;

    // Migration 49: project-scoped work trees become canonical so forks and
    // resumptions inside one project share a single navigable history.
    apply_migration_multi(
        conn,
        49,
        "promote_project_scoped_work_tree_history",
        &[
            "CREATE TABLE IF NOT EXISTS work_tree_nodes (
                id TEXT PRIMARY KEY,
                root_id TEXT NOT NULL,
                parent_id TEXT,
                scope_key TEXT NOT NULL,
                project_id TEXT,
                session_id TEXT,
                surface TEXT NOT NULL,
                kind TEXT NOT NULL,
                title TEXT NOT NULL,
                summary TEXT NOT NULL DEFAULT '',
                body TEXT NOT NULL DEFAULT '',
                label TEXT,
                status TEXT NOT NULL DEFAULT 'ok',
                sequence INTEGER NOT NULL DEFAULT 0,
                external_id TEXT,
                metadata_json TEXT NOT NULL DEFAULT '{}',
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            )",
            "CREATE TABLE IF NOT EXISTS work_tree_active_leaf (
                scope_key TEXT PRIMARY KEY,
                surface TEXT NOT NULL,
                project_id TEXT,
                session_id TEXT,
                active_node_id TEXT NOT NULL,
                updated_at INTEGER NOT NULL
            )",
            "UPDATE work_tree_nodes
             SET scope_key = surface || ':project:' || project_id
             WHERE project_id IS NOT NULL AND project_id != ''",
            "CREATE TEMP TABLE IF NOT EXISTS work_tree_active_leaf_snapshot AS
             SELECT * FROM work_tree_active_leaf",
            "DELETE FROM work_tree_active_leaf WHERE project_id IS NOT NULL AND project_id != ''",
            "INSERT OR REPLACE INTO work_tree_active_leaf
                (scope_key, surface, project_id, session_id, active_node_id, updated_at)
             SELECT
                surface || ':project:' || project_id,
                surface,
                project_id,
                NULL,
                active_node_id,
                updated_at
             FROM (
                SELECT
                    surface,
                    project_id,
                    active_node_id,
                    updated_at,
                    ROW_NUMBER() OVER (
                        PARTITION BY surface, project_id
                        ORDER BY updated_at DESC
                    ) AS rn
                FROM work_tree_active_leaf_snapshot
                WHERE project_id IS NOT NULL AND project_id != ''
             ) ranked
             WHERE rn = 1",
            "DROP TABLE IF EXISTS work_tree_active_leaf_snapshot",
        ],
    )?;

    apply_migration_multi(
        conn,
        50,
        "add_knowledge_memo_artifact_metadata",
        &[
            "CREATE TABLE IF NOT EXISTS knowledge_memos (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                title TEXT NOT NULL,
                body TEXT NOT NULL,
                citation_ids_json TEXT NOT NULL,
                updated_at TEXT NOT NULL
            )",
            "CREATE INDEX IF NOT EXISTS idx_knowledge_memos_project ON knowledge_memos(project_id)",
            "ALTER TABLE knowledge_memos ADD COLUMN artifact_type TEXT NOT NULL DEFAULT 'memo'",
            "ALTER TABLE knowledge_memos ADD COLUMN source_ids_json TEXT NOT NULL DEFAULT '[]'",
            "ALTER TABLE knowledge_memos ADD COLUMN metadata_json TEXT NOT NULL DEFAULT '{}'",
        ],
    )?;

    apply_migration_multi(
        conn,
        51,
        "add_knowledge_chunk_bbox",
        &[
            "CREATE TABLE IF NOT EXISTS knowledge_chunks (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                source_id TEXT NOT NULL REFERENCES knowledge_sources(id) ON DELETE CASCADE,
                chunk_index INTEGER NOT NULL,
                title TEXT NOT NULL,
                locator TEXT NOT NULL,
                content TEXT NOT NULL,
                token_terms_json TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                UNIQUE(source_id, chunk_index)
            )",
            "CREATE INDEX IF NOT EXISTS idx_knowledge_chunks_project ON knowledge_chunks(project_id)",
            "CREATE INDEX IF NOT EXISTS idx_knowledge_chunks_source ON knowledge_chunks(source_id)",
            "ALTER TABLE knowledge_chunks ADD COLUMN bbox_json TEXT",
        ],
    )?;

    // Migration 52: projects gain extra readable folders
    apply_migration(
        conn,
        52,
        "add_project_additional_directories",
        "ALTER TABLE projects ADD COLUMN additional_directories TEXT NOT NULL DEFAULT '[]'",
    )?;

    apply_grounded_research_session_surface_migration(conn)?;

    // Migration 54: backend-owned Workroom conversation ledger. This
    // becomes the durable source of truth for visible transcripts, run
    // lifecycle, run trace events, explicit outputs, and Grounded
    // Research sources/citations.
    apply_migration_multi(
        conn,
        54,
        "create_workroom_conversation_ledger",
        CONVERSATION_LEDGER_SQL,
    )?;

    // Migration 55: durable Grounded Research provenance and structured
    // extraction records. These fields keep source identity, chunk anchors,
    // summaries, and embedding metadata explicit without changing the
    // ingestion command surface.
    apply_migration_multi(
        conn,
        55,
        "add_grounded_research_provenance",
        &[
            "CREATE TABLE IF NOT EXISTS knowledge_source_metadata (
                source_id TEXT PRIMARY KEY REFERENCES knowledge_sources(id) ON DELETE CASCADE,
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                content_hash TEXT NOT NULL,
                locator_canonical TEXT NOT NULL,
                provider TEXT,
                external_item_id TEXT,
                mime_type TEXT,
                byte_size INTEGER,
                modified_at TEXT,
                imported_at TEXT NOT NULL,
                extraction_backend TEXT NOT NULL,
                extraction_quality_json TEXT NOT NULL DEFAULT '{}',
                source_policy_snapshot_json TEXT NOT NULL DEFAULT '{}',
                static_snapshot INTEGER NOT NULL DEFAULT 1
            )",
            "CREATE INDEX IF NOT EXISTS idx_knowledge_source_metadata_project
             ON knowledge_source_metadata(project_id)",
            "CREATE INDEX IF NOT EXISTS idx_knowledge_source_metadata_hash
             ON knowledge_source_metadata(project_id, content_hash)",
            "CREATE INDEX IF NOT EXISTS idx_knowledge_source_metadata_external
             ON knowledge_source_metadata(provider, external_item_id)",
            "ALTER TABLE knowledge_chunks ADD COLUMN parent_chunk_id TEXT",
            "ALTER TABLE knowledge_chunks ADD COLUMN chunk_kind TEXT NOT NULL DEFAULT 'atomic'",
            "ALTER TABLE knowledge_chunks ADD COLUMN token_count INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE knowledge_chunks ADD COLUMN char_start INTEGER",
            "ALTER TABLE knowledge_chunks ADD COLUMN char_end INTEGER",
            "ALTER TABLE knowledge_chunks ADD COLUMN anchor_json TEXT NOT NULL DEFAULT '{}'",
            "ALTER TABLE knowledge_chunks ADD COLUMN heading_path_json TEXT NOT NULL DEFAULT '[]'",
            "ALTER TABLE knowledge_chunks ADD COLUMN source_version_hash TEXT",
            "ALTER TABLE knowledge_chunks ADD COLUMN extraction_confidence REAL",
            "CREATE TABLE IF NOT EXISTS knowledge_document_blocks (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                source_id TEXT NOT NULL REFERENCES knowledge_sources(id) ON DELETE CASCADE,
                block_index INTEGER NOT NULL,
                kind TEXT NOT NULL,
                text TEXT NOT NULL,
                char_start INTEGER,
                char_end INTEGER,
                anchor_json TEXT NOT NULL DEFAULT '{}',
                heading_path_json TEXT NOT NULL DEFAULT '[]',
                confidence REAL,
                created_at TEXT NOT NULL,
                UNIQUE(source_id, block_index)
            )",
            "CREATE INDEX IF NOT EXISTS idx_knowledge_document_blocks_project
             ON knowledge_document_blocks(project_id)",
            "CREATE INDEX IF NOT EXISTS idx_knowledge_document_blocks_source
             ON knowledge_document_blocks(source_id, block_index)",
            "CREATE TABLE IF NOT EXISTS knowledge_source_summaries (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                source_id TEXT NOT NULL REFERENCES knowledge_sources(id) ON DELETE CASCADE,
                summary_kind TEXT NOT NULL,
                anchor_json TEXT NOT NULL DEFAULT '{}',
                text TEXT NOT NULL,
                token_count INTEGER NOT NULL DEFAULT 0,
                model TEXT NOT NULL,
                created_at TEXT NOT NULL,
                UNIQUE(source_id, summary_kind, anchor_json)
            )",
            "CREATE INDEX IF NOT EXISTS idx_knowledge_source_summaries_project
             ON knowledge_source_summaries(project_id)",
            "CREATE INDEX IF NOT EXISTS idx_knowledge_source_summaries_source
             ON knowledge_source_summaries(source_id)",
            "CREATE TABLE IF NOT EXISTS knowledge_indexes (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                index_kind TEXT NOT NULL,
                model TEXT NOT NULL,
                status TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                UNIQUE(project_id, index_kind, model)
            )",
            "CREATE TABLE IF NOT EXISTS knowledge_chunk_embeddings (
                chunk_id TEXT NOT NULL REFERENCES knowledge_chunks(id) ON DELETE CASCADE,
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                model TEXT NOT NULL,
                vector_json TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                PRIMARY KEY(chunk_id, model)
            )",
            "ALTER TABLE knowledge_chunk_embeddings ADD COLUMN dimensions INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE knowledge_chunk_embeddings ADD COLUMN content_hash TEXT NOT NULL DEFAULT ''",
            "ALTER TABLE knowledge_chunk_embeddings ADD COLUMN vector_format TEXT NOT NULL DEFAULT 'json_f32'",
        ],
    )?;

    apply_gr_fts_migration(conn)?;
    apply_conversation_ledger_event_spine_migration(conn)?;

    // Migration 58: Copilot cooperative artifact sessions. Work, Plan,
    // and Grounded Research produce completed outputs; Copilot keeps a
    // durable collaborative document projection plus an append-only event
    // ledger so the UI renders state instead of owning it.
    apply_migration_multi(
        conn,
        58,
        "create_copilot_artifact_sessions",
        &[
            "CREATE TABLE IF NOT EXISTS copilot_sessions (
                id TEXT PRIMARY KEY,
                project_id TEXT REFERENCES projects(id) ON DELETE SET NULL,
                kind TEXT NOT NULL,
                title TEXT NOT NULL,
                source_path TEXT,
                session_json TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                archived_at TEXT
            )",
            "CREATE INDEX IF NOT EXISTS idx_copilot_sessions_project
             ON copilot_sessions(project_id, kind, updated_at DESC)",
            "CREATE INDEX IF NOT EXISTS idx_copilot_sessions_kind
             ON copilot_sessions(kind, updated_at DESC)",
            "CREATE TABLE IF NOT EXISTS copilot_events (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL REFERENCES copilot_sessions(id) ON DELETE CASCADE,
                project_id TEXT REFERENCES projects(id) ON DELETE SET NULL,
                sequence INTEGER NOT NULL,
                event_type TEXT NOT NULL,
                actor TEXT NOT NULL,
                payload_json TEXT NOT NULL DEFAULT '{}',
                created_at TEXT NOT NULL,
                UNIQUE(session_id, sequence)
            )",
            "CREATE INDEX IF NOT EXISTS idx_copilot_events_session
             ON copilot_events(session_id, sequence)",
            "CREATE INDEX IF NOT EXISTS idx_copilot_events_project
             ON copilot_events(project_id, created_at DESC)",
        ],
    )?;

    // Migration 59: Spreadsheet model architecture. Workbench Spreadsheet
    // sessions render from a durable model ledger plus a per-model DuckDB
    // file instead of treating the UI projection as the source of truth.
    apply_migration_multi(
        conn,
        59,
        "create_spreadsheet_model_ledger",
        &[
            "CREATE TABLE IF NOT EXISTS spreadsheet_models (
                id TEXT PRIMARY KEY,
                project_id TEXT REFERENCES projects(id) ON DELETE SET NULL,
                session_id TEXT,
                title TEXT NOT NULL,
                source_path TEXT,
                format TEXT NOT NULL,
                duckdb_path TEXT NOT NULL,
                active_snapshot_id TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                archived_at TEXT
            )",
            "CREATE INDEX IF NOT EXISTS idx_spreadsheet_models_project
             ON spreadsheet_models(project_id, updated_at DESC)",
            "CREATE INDEX IF NOT EXISTS idx_spreadsheet_models_session
             ON spreadsheet_models(session_id)",
            "CREATE TABLE IF NOT EXISTS spreadsheet_model_events (
                id TEXT PRIMARY KEY,
                model_id TEXT NOT NULL REFERENCES spreadsheet_models(id) ON DELETE CASCADE,
                session_id TEXT,
                sequence INTEGER NOT NULL,
                event_type TEXT NOT NULL,
                actor TEXT NOT NULL,
                payload_json TEXT NOT NULL DEFAULT '{}',
                snapshot_id TEXT,
                created_at TEXT NOT NULL,
                UNIQUE(model_id, sequence)
            )",
            "CREATE INDEX IF NOT EXISTS idx_spreadsheet_model_events_model
             ON spreadsheet_model_events(model_id, sequence)",
            "CREATE TABLE IF NOT EXISTS spreadsheet_sources (
                id TEXT PRIMARY KEY,
                model_id TEXT NOT NULL REFERENCES spreadsheet_models(id) ON DELETE CASCADE,
                title TEXT NOT NULL,
                uri TEXT,
                source_type TEXT,
                anchor_json TEXT NOT NULL DEFAULT '{}',
                excerpt TEXT,
                retrieved_at TEXT,
                created_at TEXT NOT NULL
            )",
            "CREATE INDEX IF NOT EXISTS idx_spreadsheet_sources_model
             ON spreadsheet_sources(model_id)",
            "CREATE TABLE IF NOT EXISTS spreadsheet_snapshots (
                id TEXT PRIMARY KEY,
                model_id TEXT NOT NULL REFERENCES spreadsheet_models(id) ON DELETE CASCADE,
                sequence INTEGER NOT NULL,
                label TEXT NOT NULL,
                duckdb_path TEXT NOT NULL,
                summary TEXT NOT NULL,
                created_at TEXT NOT NULL,
                UNIQUE(model_id, sequence)
            )",
            "CREATE INDEX IF NOT EXISTS idx_spreadsheet_snapshots_model
             ON spreadsheet_snapshots(model_id, sequence)",
        ],
    )?;

    // Migration 60: One per-project web-access resolver. The global
    // trusted-only toggle survives only as the no-project fallback, so
    // stamp its restriction onto existing projects (fail closed):
    // projects whose policy said `any_domain` become `approved_domains`,
    // and projects with no policy row get one whose empty allowlist
    // resolves to the global default trusted domains — exactly the old
    // trusted-only behavior.
    apply_migration_multi(
        conn,
        60,
        "stamp_trusted_only_onto_project_web_policies",
        &[
            "UPDATE knowledge_source_policies
                SET web_access = 'approved_domains'
              WHERE web_access = 'any_domain'
                AND (SELECT value_json FROM settings
                      WHERE key = 'workroom.trusted_only') = 'true'",
            "INSERT INTO knowledge_source_policies (
                project_id, web_access, connector_access, allow_local_files,
                allow_pasted_text, allow_web_search, allowed_domains_json,
                blocked_domains_json, updated_at, selected_source_ids_json
             )
             SELECT id, 'approved_domains', 'connected', 1, 1, 0, '[]', '[]',
                    strftime('%Y-%m-%dT%H:%M:%SZ', 'now'), '[]'
               FROM projects
              WHERE (SELECT value_json FROM settings
                      WHERE key = 'workroom.trusted_only') = 'true'
                AND id NOT IN (SELECT project_id FROM knowledge_source_policies)",
        ],
    )?;

    // Migration 61: project policies can opt out of the shared default
    // trusted-domain list when web access is approved-domains only.
    apply_migration_multi(
        conn,
        61,
        "add_include_default_trusted_to_knowledge_policy",
        &["ALTER TABLE knowledge_source_policies ADD COLUMN include_default_trusted INTEGER NOT NULL DEFAULT 1"],
    )?;

    // Migration 62: uploaded sources are materialized as files in the
    // project's sources directory; record where, so removing the source
    // can clean up its file.
    apply_migration_multi(
        conn,
        62,
        "add_materialized_path_to_knowledge_source_metadata",
        &["ALTER TABLE knowledge_source_metadata ADD COLUMN materialized_path TEXT"],
    )?;

    // Migration 63: MCP connectors and Routines. Drops two dead tables
    // whose feature systems were deleted (scheduled_executions belonged
    // to the removed action scheduler; connector_instances to the removed
    // cloud connector service — both had zero readers/writers) and
    // creates the tables for the shipped features that replace them:
    // `mcp_servers` (user-configured MCP connector endpoints; secrets
    // live in the OS keychain, never here), `routines` (recurring agent
    // runs on a cron schedule), and `routine_runs` (per-fire history for
    // the Routines inbox).
    apply_migration_multi(
        conn,
        63,
        "create_mcp_servers_and_routines",
        &[
            "DROP TABLE IF EXISTS scheduled_executions",
            "DROP TABLE IF EXISTS connector_instances",
            "CREATE TABLE IF NOT EXISTS mcp_servers (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                transport TEXT NOT NULL,
                endpoint TEXT NOT NULL,
                enabled INTEGER NOT NULL DEFAULT 1,
                created_at INTEGER NOT NULL
            )",
            "CREATE TABLE IF NOT EXISTS routines (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                prompt TEXT NOT NULL,
                project_id TEXT,
                cron_expr TEXT NOT NULL,
                enabled INTEGER NOT NULL DEFAULT 1,
                next_run_at INTEGER,
                last_run_at INTEGER,
                created_at INTEGER NOT NULL
            )",
            "CREATE TABLE IF NOT EXISTS routine_runs (
                id TEXT PRIMARY KEY,
                routine_id TEXT NOT NULL,
                fired_at INTEGER NOT NULL,
                catch_up INTEGER NOT NULL DEFAULT 0,
                status TEXT NOT NULL DEFAULT 'fired',
                detail TEXT,
                session_id TEXT
            )",
            "CREATE INDEX IF NOT EXISTS idx_routine_runs_routine
                ON routine_runs(routine_id, fired_at DESC)",
            "CREATE INDEX IF NOT EXISTS idx_routines_due
                ON routines(enabled, next_run_at)",
        ],
    )?;

    // Migration 64: zip-surgery lossless export. Imported workbooks retain
    // a copy of the original .xlsx/.xlsm package beside the model's DuckDB
    // file; export patches that package in place instead of rewriting the
    // workbook, so parts the model does not parse (styles, themes, macros,
    // media, charts, pivot caches) survive byte-for-byte. NULL means "no
    // retained package" (agent-created models, pre-migration imports) and
    // falls back to the rebuilt-workbook writer.
    apply_migration_multi(
        conn,
        64,
        "add_source_package_path_to_spreadsheet_models",
        &[
            // Idempotent re-assert of migration 59's table so the ALTER also
            // applies on synthetic snapshots that seed the migrations table
            // without every historical table (tests/migration_round_trip.rs
            // seeds only the tables migrations 60+ touch). No-ops on real
            // databases, where migration 59 already created it.
            "CREATE TABLE IF NOT EXISTS spreadsheet_models (
                id TEXT PRIMARY KEY,
                project_id TEXT REFERENCES projects(id) ON DELETE SET NULL,
                session_id TEXT,
                title TEXT NOT NULL,
                source_path TEXT,
                format TEXT NOT NULL,
                duckdb_path TEXT NOT NULL,
                active_snapshot_id TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                archived_at TEXT
            )",
            "ALTER TABLE spreadsheet_models ADD COLUMN source_package_path TEXT",
        ],
    )?;

    // Migration 65: Grounded Research storage rename. The feature's tables
    // move from their historical `knowledge_*` names to `gr_*`, and
    // GR projects switch `project_type` from 'knowledge' to 'gr'. Earlier
    // migrations keep their original SQL, so fresh databases first create
    // the old names and this migration renames them in place; tables that
    // already exist under their new names (e.g. `gr_chunks_fts` from
    // migration 56, or runtime ensure-paths) are skipped.
    apply_gr_rename_migration(conn)?;

    // Migration 66: spreadsheet-model import affinity + truncation flag.
    // `source_hash` is the SHA-256 of the source file's bytes at import
    // time (NULL when the model has no source file, e.g. agent-created
    // models); the agent import tool matches path + hash to return the
    // already-imported model instead of forking a duplicate. `truncated`
    // records that at least one sheet hit the import row cap, so later
    // stages can refuse to present a silently incomplete workbook as
    // complete.
    apply_migration_multi(
        conn,
        66,
        "add_spreadsheet_model_source_hash_and_truncated",
        &[
            // Idempotent re-assert of the table (same rationale as
            // migration 64): synthetic migration snapshots may seed the
            // migrations table without every historical table. Includes
            // migration 64's column because 64 always precedes 66. No-ops
            // on real databases.
            "CREATE TABLE IF NOT EXISTS spreadsheet_models (
                id TEXT PRIMARY KEY,
                project_id TEXT REFERENCES projects(id) ON DELETE SET NULL,
                session_id TEXT,
                title TEXT NOT NULL,
                source_path TEXT,
                format TEXT NOT NULL,
                duckdb_path TEXT NOT NULL,
                active_snapshot_id TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                archived_at TEXT,
                source_package_path TEXT
            )",
            "ALTER TABLE spreadsheet_models ADD COLUMN source_hash TEXT",
            "ALTER TABLE spreadsheet_models ADD COLUMN truncated INTEGER NOT NULL DEFAULT 0",
        ],
    )?;

    // Migration 67: per-thread projection-currency stamp + dirty triggers.
    // Lets thread reads skip the full ledger replay when nothing changed;
    // see CONVERSATION_PROJECTION_STATE_SQL.
    apply_conversation_projection_state_migration(conn)?;

    // Migration 68: product rename from Copilot to Workmate. Migration 58
    // is append-only history, so rename its live tables and indexes here
    // rather than changing already-applied SQL. Existing local sessions are
    // retained; only the current storage contract uses the Workmate name.
    apply_workmate_storage_rename_migration(conn)?;

    // Migration 69: per-project connector selection. A connector's tool
    // catalogue is inlined into `connector_call`'s description at run
    // start, so every connected server costs prompt tokens and attention
    // in every run of every project. A row here means "this project uses
    // this connector"; NO rows for a project means every enabled
    // connector, which keeps existing installs working untouched.
    apply_migration_multi(
        conn,
        69,
        "create_project_connectors",
        &[
            "CREATE TABLE IF NOT EXISTS project_connectors (
                project_id TEXT NOT NULL,
                server_id TEXT NOT NULL,
                PRIMARY KEY (project_id, server_id)
            )",
            "CREATE INDEX IF NOT EXISTS idx_project_connectors_project
                ON project_connectors(project_id)",
        ],
    )?;

    // Migration 70: product rename from Workmate to Workbench (the surface;
    // "Workmate" now names only the chat/code panel UI). Migrations 58 and 68
    // are append-only history, so rename the live tables and indexes here
    // rather than changing already-applied SQL.
    apply_workbench_storage_rename_migration(conn)?;

    // Migration 71: drop the dead skill/workflow tables (master-plan
    // amendment SL12). Migrations 2, 3, and 9 created them for the legacy
    // full app's DB-backed skill and workflow systems; that code was
    // deleted in the minimal-product strip, and file-based skills
    // (src-tauri/skills/) replaced the skills table. workflow_history is
    // equally reader-less and its workflow_id FK references workflows,
    // which would otherwise dangle — child drops before parent so FK
    // enforcement never fires.
    apply_migration_multi(
        conn,
        71,
        "drop_dead_skill_and_workflow_tables",
        &[
            "DROP TABLE IF EXISTS workflow_history",
            "DROP TABLE IF EXISTS workflows",
            "DROP TABLE IF EXISTS skills",
        ],
    )?;

    // Migration 72: run-scoped tool-result handles (bounded-results plan
    // C1). Rows are the authority for stored oversized tool results;
    // payload bodies live as files under app-data/tool_result_handles/.
    // model_id/snapshot_id/ledger_seq are nullable until the envelope
    // increment threads real spreadsheet bindings through.
    apply_migration_multi(
        conn,
        72,
        "tool_result_handles",
        &[
            "CREATE TABLE IF NOT EXISTS tool_result_handles (
                id TEXT PRIMARY KEY,
                run_session_id TEXT NOT NULL,
                tool_name TEXT NOT NULL,
                model_id TEXT,
                snapshot_id TEXT,
                ledger_seq INTEGER,
                payload_bytes INTEGER NOT NULL,
                created_at INTEGER NOT NULL
            )",
            "CREATE INDEX IF NOT EXISTS idx_tool_result_handles_run
                ON tool_result_handles (run_session_id, created_at)",
        ],
    )?;

    // Migration 73: file_changes is a run-scoped internal table, keyed by the
    // agent's runtime channel id. Runtime ids (workmate-run:<id>,
    // general-chat:<id>, routine-run-<uuid>) name no session, so the sessions
    // foreign key forced every such run to fabricate a `sessions` row before
    // it could record anything — a row written to look like a user session,
    // which the Workroom sidebar then had to filter back out by matching id
    // prefixes.
    //
    // tool_result_handles (migration 72) already keys run-scoped rows by
    // run_session_id with no foreign key; this brings file_changes in line.
    // SQLite cannot drop a constraint in place, so the table is rebuilt.
    // Rebuilding a CHILD table is safe under `PRAGMA foreign_keys = ON`:
    // nothing references file_changes, so the DROP fires no cascade and the
    // RENAME rewrites no other table's foreign-key clause.
    apply_migration_multi(
        conn,
        73,
        "drop_file_changes_session_fk",
        &[
            "CREATE TABLE IF NOT EXISTS file_changes_rebuild (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL,
                file_path TEXT NOT NULL,
                change_type TEXT NOT NULL,
                additions INTEGER NOT NULL DEFAULT 0,
                deletions INTEGER NOT NULL DEFAULT 0,
                diff_text TEXT,
                recorded_at INTEGER NOT NULL
            )",
            "INSERT INTO file_changes_rebuild
                (id, session_id, file_path, change_type, additions, deletions, diff_text, recorded_at)
             SELECT id, session_id, file_path, change_type, additions, deletions, diff_text, recorded_at
             FROM file_changes",
            "DROP TABLE file_changes",
            "ALTER TABLE file_changes_rebuild RENAME TO file_changes",
            "CREATE INDEX IF NOT EXISTS idx_file_changes_session
                ON file_changes (session_id, recorded_at)",
        ],
    )?;

    // Migration 74: a routine records the Workroom mode it runs in. The
    // fire path hardcoded Work, so a routine that maintains a repository
    // (regenerate a client, run the migration check, fix lint) had no way
    // to reach the coding surface. The column default backfills every
    // existing routine as 'work', which is exactly what they were doing.
    //
    // Mode is free text here and constrained at the command boundary
    // (commands/routines.rs accepts only 'work' and 'code'), so widening
    // the set later needs no table rebuild.
    apply_migration_multi(
        conn,
        74,
        "add_mode_to_routines",
        &["ALTER TABLE routines ADD COLUMN mode TEXT NOT NULL DEFAULT 'work'"],
    )?;

    // Migration 75: a task's stored model counts only after the user picks
    // it. Every task created before this stored the THEN-default model and
    // nothing read it back, so it names a model nobody chose. The default
    // backfills every existing row as unpinned: legacy tasks follow the
    // current default. Only an explicit pick in the task's model picker
    // sets the column (and a fork of such a task inherits it).
    apply_migration_multi(
        conn,
        75,
        "add_provider_pinned_to_sessions",
        &["ALTER TABLE sessions ADD COLUMN provider_pinned INTEGER NOT NULL DEFAULT 0"],
    )?;

    // Migration 76: pdf_edit retired into the canonical GlassPDF tools and
    // pdf_export (the atomic cutover). A trust policy the user saved for
    // pdf_edit governed PDF WRITES (reads went through inspect), so it moves
    // to the tools that write: apply_pdf_edits, save_pdf and pdf_export.
    // The reads (open_pdf, inspect_pdf, verify_pdf_edits) keep their
    // defaults rather than inherit a write denial. A policy already saved
    // under a successor's name wins (INSERT OR IGNORE), and the retired row
    // goes, so no stored policy names a tool that no longer exists.
    apply_migration_multi(
        conn,
        76,
        "move_pdf_edit_trust_policy_to_its_successors",
        &[
            "INSERT OR IGNORE INTO trust_policies (tool_name, policy, updated_at)
             SELECT successor.name, legacy.policy, legacy.updated_at
             FROM trust_policies AS legacy
             CROSS JOIN (SELECT 'apply_pdf_edits' AS name
                         UNION ALL SELECT 'save_pdf'
                         UNION ALL SELECT 'pdf_export') AS successor
             WHERE legacy.tool_name = 'pdf_edit'",
            "DELETE FROM trust_policies WHERE tool_name = 'pdf_edit'",
        ],
    )?;

    // Migration 77: connectors are global (product decision, 2026-10-04).
    // Every enabled, connected connector serves every project's runs, and
    // Settings -> Connectors turns each one on or off (mcp_servers.enabled),
    // so migration 69's per-project selection has no reader left. Dropping
    // the table drops its index with it.
    apply_migration_multi(
        conn,
        77,
        "drop_project_connectors",
        &["DROP TABLE IF EXISTS project_connectors"],
    )?;

    // Existing tasks retain their pin or mode-specific default. Following the
    // app's model is a separate, explicit choice that survives a run or fork.
    apply_migration_multi(
        conn,
        78,
        "add_provider_follows_app_to_sessions",
        &["ALTER TABLE sessions ADD COLUMN provider_follows_app INTEGER NOT NULL DEFAULT 0
           CHECK (provider_follows_app IN (0, 1) AND (provider_follows_app = 0 OR provider_pinned = 0))"],
    )?;

    // Migration 79: index every foreign-key child column that had none.
    // Deleting a parent looks up its children by that column, so without an
    // index each deleted row scanned the whole child table, and purging one
    // thread slowed with every other thread's history. Nullable columns get
    // a partial index: most hold NULL, and a NULL row then costs no write.
    // `tests/migration_round_trip.rs` holds later migrations to this
    // (FK INDEX LOCK).
    apply_migration_multi(
        conn,
        79,
        "index_foreign_key_child_columns",
        &[
            "CREATE INDEX IF NOT EXISTS idx_conversation_ledger_events_causal_event_id_fk
                ON conversation_ledger_events(causal_event_id)
                WHERE causal_event_id IS NOT NULL",
            "CREATE INDEX IF NOT EXISTS idx_conversation_ledger_events_parent_event_id_fk
                ON conversation_ledger_events(parent_event_id)
                WHERE parent_event_id IS NOT NULL",
            "CREATE INDEX IF NOT EXISTS idx_conversations_session_id_fk
                ON conversations(session_id)",
            "CREATE INDEX IF NOT EXISTS idx_execution_traces_session_id_fk
                ON execution_traces(session_id)",
            "CREATE INDEX IF NOT EXISTS idx_messages_session_id_fk
                ON messages(session_id)",
            "CREATE INDEX IF NOT EXISTS idx_run_events_parent_event_id_fk
                ON run_events(parent_event_id)
                WHERE parent_event_id IS NOT NULL",
            "CREATE INDEX IF NOT EXISTS idx_sessions_project_id_fk
                ON sessions(project_id)
                WHERE project_id IS NOT NULL",
            "CREATE INDEX IF NOT EXISTS idx_thread_branches_active_leaf_message_id_fk
                ON thread_branches(active_leaf_message_id)
                WHERE active_leaf_message_id IS NOT NULL",
            "CREATE INDEX IF NOT EXISTS idx_thread_branches_forked_from_message_id_fk
                ON thread_branches(forked_from_message_id)
                WHERE forked_from_message_id IS NOT NULL",
            "CREATE INDEX IF NOT EXISTS idx_thread_branches_parent_branch_id_fk
                ON thread_branches(parent_branch_id)
                WHERE parent_branch_id IS NOT NULL",
            "CREATE INDEX IF NOT EXISTS idx_thread_branches_root_message_id_fk
                ON thread_branches(root_message_id)
                WHERE root_message_id IS NOT NULL",
            "CREATE INDEX IF NOT EXISTS idx_thread_messages_retry_of_message_id_fk
                ON thread_messages(retry_of_message_id)
                WHERE retry_of_message_id IS NOT NULL",
            "CREATE INDEX IF NOT EXISTS idx_thread_runs_assistant_message_id_fk
                ON thread_runs(assistant_message_id)
                WHERE assistant_message_id IS NOT NULL",
            "CREATE INDEX IF NOT EXISTS idx_thread_runs_user_message_id_fk
                ON thread_runs(user_message_id)",
            "CREATE INDEX IF NOT EXISTS idx_workroom_artifacts_action_id_fk
                ON workroom_artifacts(action_id)
                WHERE action_id IS NOT NULL",
        ],
    )?;

    tracing::info!("Database migrations complete");
    Ok(())
}

fn apply_workbench_storage_rename_migration(
    conn: &Connection,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let applied: bool = conn.query_row(
        "SELECT COUNT(*) > 0 FROM migrations WHERE id = ?",
        [70],
        |row| row.get(0),
    )?;
    if applied {
        return Ok(());
    }

    tracing::info!("Applying migration 70: rename_workmate_storage_to_workbench");
    conn.execute_batch("BEGIN IMMEDIATE TRANSACTION")?;
    let result = (|| -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let table_exists = |name: &str| -> Result<bool, rusqlite::Error> {
            conn.query_row(
                "SELECT COUNT(*) > 0 FROM sqlite_master WHERE type = 'table' AND name = ?1",
                [name],
                |row| row.get(0),
            )
        };

        if table_exists("workmate_sessions")? && !table_exists("workbench_sessions")? {
            conn.execute_batch("ALTER TABLE workmate_sessions RENAME TO workbench_sessions")?;
        }
        if table_exists("workmate_events")? && !table_exists("workbench_events")? {
            conn.execute_batch("ALTER TABLE workmate_events RENAME TO workbench_events")?;
        }

        // Synthetic migration snapshots may not contain migration 58/68's
        // tables. Reassert the current schema so migration tests and repaired
        // development databases converge on the same Workbench contract.
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS workbench_sessions (
                id TEXT PRIMARY KEY,
                project_id TEXT REFERENCES projects(id) ON DELETE SET NULL,
                kind TEXT NOT NULL,
                title TEXT NOT NULL,
                source_path TEXT,
                session_json TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                archived_at TEXT
            );
            CREATE TABLE IF NOT EXISTS workbench_events (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL REFERENCES workbench_sessions(id) ON DELETE CASCADE,
                project_id TEXT REFERENCES projects(id) ON DELETE SET NULL,
                sequence INTEGER NOT NULL,
                event_type TEXT NOT NULL,
                actor TEXT NOT NULL,
                payload_json TEXT NOT NULL DEFAULT '{}',
                created_at TEXT NOT NULL,
                UNIQUE(session_id, sequence)
            );
            DROP INDEX IF EXISTS idx_workmate_sessions_project;
            DROP INDEX IF EXISTS idx_workmate_sessions_kind;
            DROP INDEX IF EXISTS idx_workmate_events_session;
            DROP INDEX IF EXISTS idx_workmate_events_project;
            CREATE INDEX IF NOT EXISTS idx_workbench_sessions_project
                ON workbench_sessions(project_id, kind, updated_at DESC);
            CREATE INDEX IF NOT EXISTS idx_workbench_sessions_kind
                ON workbench_sessions(kind, updated_at DESC);
            CREATE INDEX IF NOT EXISTS idx_workbench_events_session
                ON workbench_events(session_id, sequence);
            CREATE INDEX IF NOT EXISTS idx_workbench_events_project
                ON workbench_events(project_id, created_at DESC);",
        )?;

        conn.execute(
            "UPDATE workbench_events
             SET event_type = 'workbench.' || substr(event_type, length('workmate.') + 1)
             WHERE event_type LIKE 'workmate.%'",
            [],
        )?;
        conn.execute(
            "INSERT INTO migrations (id, name, applied_at) VALUES (?, ?, ?)",
            rusqlite::params![
                70,
                "rename_workmate_storage_to_workbench",
                chrono::Utc::now().timestamp()
            ],
        )?;
        Ok(())
    })();

    match result {
        Ok(()) => conn.execute_batch("COMMIT")?,
        Err(error) => {
            let _ = conn.execute_batch("ROLLBACK");
            return Err(error);
        }
    }

    Ok(())
}

fn apply_workmate_storage_rename_migration(
    conn: &Connection,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let applied: bool = conn.query_row(
        "SELECT COUNT(*) > 0 FROM migrations WHERE id = ?",
        [68],
        |row| row.get(0),
    )?;
    if applied {
        return Ok(());
    }

    tracing::info!("Applying migration 68: rename_copilot_storage_to_workmate");
    conn.execute_batch("BEGIN IMMEDIATE TRANSACTION")?;
    let result = (|| -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let table_exists = |name: &str| -> Result<bool, rusqlite::Error> {
            conn.query_row(
                "SELECT COUNT(*) > 0 FROM sqlite_master WHERE type = 'table' AND name = ?1",
                [name],
                |row| row.get(0),
            )
        };

        if table_exists("copilot_sessions")? && !table_exists("workmate_sessions")? {
            conn.execute_batch("ALTER TABLE copilot_sessions RENAME TO workmate_sessions")?;
        }
        if table_exists("copilot_events")? && !table_exists("workmate_events")? {
            conn.execute_batch("ALTER TABLE copilot_events RENAME TO workmate_events")?;
        }

        // Synthetic migration snapshots may not contain migration 58's
        // tables. Reassert the current schema so migration tests and repaired
        // development databases converge on the same Workmate contract.
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS workmate_sessions (
                id TEXT PRIMARY KEY,
                project_id TEXT REFERENCES projects(id) ON DELETE SET NULL,
                kind TEXT NOT NULL,
                title TEXT NOT NULL,
                source_path TEXT,
                session_json TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                archived_at TEXT
            );
            CREATE TABLE IF NOT EXISTS workmate_events (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL REFERENCES workmate_sessions(id) ON DELETE CASCADE,
                project_id TEXT REFERENCES projects(id) ON DELETE SET NULL,
                sequence INTEGER NOT NULL,
                event_type TEXT NOT NULL,
                actor TEXT NOT NULL,
                payload_json TEXT NOT NULL DEFAULT '{}',
                created_at TEXT NOT NULL,
                UNIQUE(session_id, sequence)
            );
            DROP INDEX IF EXISTS idx_copilot_sessions_project;
            DROP INDEX IF EXISTS idx_copilot_sessions_kind;
            DROP INDEX IF EXISTS idx_copilot_events_session;
            DROP INDEX IF EXISTS idx_copilot_events_project;
            CREATE INDEX IF NOT EXISTS idx_workmate_sessions_project
                ON workmate_sessions(project_id, kind, updated_at DESC);
            CREATE INDEX IF NOT EXISTS idx_workmate_sessions_kind
                ON workmate_sessions(kind, updated_at DESC);
            CREATE INDEX IF NOT EXISTS idx_workmate_events_session
                ON workmate_events(session_id, sequence);
            CREATE INDEX IF NOT EXISTS idx_workmate_events_project
                ON workmate_events(project_id, created_at DESC);",
        )?;

        conn.execute(
            "UPDATE workmate_events
             SET event_type = 'workmate.' || substr(event_type, length('copilot.') + 1)
             WHERE event_type LIKE 'copilot.%'",
            [],
        )?;
        conn.execute(
            "INSERT INTO migrations (id, name, applied_at) VALUES (?, ?, ?)",
            rusqlite::params![
                68,
                "rename_copilot_storage_to_workmate",
                chrono::Utc::now().timestamp()
            ],
        )?;
        Ok(())
    })();

    match result {
        Ok(()) => conn.execute_batch("COMMIT")?,
        Err(error) => {
            let _ = conn.execute_batch("ROLLBACK");
            return Err(error);
        }
    }

    Ok(())
}

fn apply_conversation_projection_state_migration(
    conn: &Connection,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let applied: bool = conn.query_row(
        "SELECT COUNT(*) > 0 FROM migrations WHERE id = ?",
        [67],
        |row| row.get(0),
    )?;
    if applied {
        return Ok(());
    }

    tracing::info!("Applying migration 67: create_conversation_projection_state");
    conn.execute_batch("BEGIN IMMEDIATE TRANSACTION")?;
    let result = (|| -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        // Idempotent re-assert of migrations 54 + 57 DDL so the triggers
        // below can be created on synthetic snapshots that seed the
        // migrations table without every historical table (see migration
        // 64's precedent). No-ops on real databases.
        for sql in CONVERSATION_LEDGER_SQL {
            execute_migration_sql(conn, sql)?;
        }
        for sql in CONVERSATION_LEDGER_EVENT_SPINE_SQL {
            execute_migration_sql(conn, sql)?;
        }
        for sql in CONVERSATION_PROJECTION_STATE_SQL {
            execute_migration_sql(conn, sql)?;
        }
        for sql in conversation_projection_dirty_trigger_sql() {
            execute_migration_sql(conn, &sql)?;
        }
        conn.execute(
            "INSERT INTO migrations (id, name, applied_at) VALUES (?, ?, ?)",
            rusqlite::params![
                67,
                "create_conversation_projection_state",
                chrono::Utc::now().timestamp()
            ],
        )?;
        Ok(())
    })();
    match result {
        Ok(()) => conn.execute_batch("COMMIT")?,
        Err(error) => {
            let _ = conn.execute_batch("ROLLBACK");
            return Err(error);
        }
    }

    Ok(())
}

/// Migration 65 body. Rename-only, so every step is guarded by a
/// `sqlite_master` existence check: on databases where a table was already
/// created under its `gr_*` name there is nothing to rename, and creating an
/// index against a missing table would fail.
fn apply_gr_rename_migration(
    conn: &Connection,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let applied: bool = conn.query_row(
        "SELECT COUNT(*) > 0 FROM migrations WHERE id = ?",
        [65],
        |row| row.get(0),
    )?;
    if applied {
        return Ok(());
    }

    const TABLE_RENAMES: &[(&str, &str)] = &[
        ("knowledge_sources", "gr_sources"),
        ("knowledge_pages", "gr_pages"),
        ("knowledge_memos", "gr_memos"),
        ("knowledge_chunks", "gr_chunks"),
        ("knowledge_source_policies", "gr_source_policies"),
        ("knowledge_chunk_embeddings", "gr_chunk_embeddings"),
        ("knowledge_source_sets", "gr_source_sets"),
        ("knowledge_comments", "gr_comments"),
        ("knowledge_ingestion_jobs", "gr_ingestion_jobs"),
        ("knowledge_source_metadata", "gr_source_metadata"),
        ("knowledge_document_blocks", "gr_document_blocks"),
        ("knowledge_source_summaries", "gr_source_summaries"),
        ("knowledge_indexes", "gr_indexes"),
        // FTS5 supports ALTER TABLE ... RENAME; its shadow tables follow.
        ("knowledge_chunks_fts", "gr_chunks_fts"),
    ];

    // (old index name, create statement against the renamed table). Column
    // lists mirror the historical DDL in earlier migrations.
    const INDEX_RENAMES: &[(&str, &str, &str)] = &[
        (
            "idx_knowledge_sources_project",
            "gr_sources",
            "CREATE INDEX IF NOT EXISTS idx_gr_sources_project ON gr_sources(project_id)",
        ),
        (
            "idx_knowledge_pages_project",
            "gr_pages",
            "CREATE INDEX IF NOT EXISTS idx_gr_pages_project ON gr_pages(project_id)",
        ),
        (
            "idx_knowledge_memos_project",
            "gr_memos",
            "CREATE INDEX IF NOT EXISTS idx_gr_memos_project ON gr_memos(project_id)",
        ),
        (
            "idx_knowledge_chunks_project",
            "gr_chunks",
            "CREATE INDEX IF NOT EXISTS idx_gr_chunks_project ON gr_chunks(project_id)",
        ),
        (
            "idx_knowledge_chunks_source",
            "gr_chunks",
            "CREATE INDEX IF NOT EXISTS idx_gr_chunks_source ON gr_chunks(source_id)",
        ),
        (
            "idx_knowledge_chunk_embeddings_project",
            "gr_chunk_embeddings",
            "CREATE INDEX IF NOT EXISTS idx_gr_chunk_embeddings_project ON gr_chunk_embeddings(project_id)",
        ),
        (
            "idx_knowledge_chunk_embeddings_model",
            "gr_chunk_embeddings",
            "CREATE INDEX IF NOT EXISTS idx_gr_chunk_embeddings_model ON gr_chunk_embeddings(model)",
        ),
        (
            "idx_knowledge_source_sets_project",
            "gr_source_sets",
            "CREATE INDEX IF NOT EXISTS idx_gr_source_sets_project ON gr_source_sets(project_id)",
        ),
        (
            "idx_knowledge_source_sets_share_token",
            "gr_source_sets",
            "CREATE UNIQUE INDEX IF NOT EXISTS idx_gr_source_sets_share_token ON gr_source_sets(share_token)",
        ),
        (
            "idx_knowledge_comments_project",
            "gr_comments",
            "CREATE INDEX IF NOT EXISTS idx_gr_comments_project ON gr_comments(project_id)",
        ),
        (
            "idx_knowledge_comments_target",
            "gr_comments",
            "CREATE INDEX IF NOT EXISTS idx_gr_comments_target ON gr_comments(project_id, target_type, target_id)",
        ),
        (
            "idx_knowledge_comments_status",
            "gr_comments",
            "CREATE INDEX IF NOT EXISTS idx_gr_comments_status ON gr_comments(status)",
        ),
        (
            "idx_knowledge_ingestion_jobs_project",
            "gr_ingestion_jobs",
            "CREATE INDEX IF NOT EXISTS idx_gr_ingestion_jobs_project
                ON gr_ingestion_jobs(project_id, updated_at DESC)",
        ),
        (
            "idx_knowledge_source_metadata_project",
            "gr_source_metadata",
            "CREATE INDEX IF NOT EXISTS idx_gr_source_metadata_project
                ON gr_source_metadata(project_id)",
        ),
        (
            "idx_knowledge_source_metadata_hash",
            "gr_source_metadata",
            "CREATE INDEX IF NOT EXISTS idx_gr_source_metadata_hash
                ON gr_source_metadata(project_id, content_hash)",
        ),
        (
            "idx_knowledge_source_metadata_external",
            "gr_source_metadata",
            "CREATE INDEX IF NOT EXISTS idx_gr_source_metadata_external
                ON gr_source_metadata(provider, external_item_id)",
        ),
        (
            "idx_knowledge_document_blocks_project",
            "gr_document_blocks",
            "CREATE INDEX IF NOT EXISTS idx_gr_document_blocks_project
                ON gr_document_blocks(project_id)",
        ),
        (
            "idx_knowledge_document_blocks_source",
            "gr_document_blocks",
            "CREATE INDEX IF NOT EXISTS idx_gr_document_blocks_source
                ON gr_document_blocks(source_id, block_index)",
        ),
        (
            "idx_knowledge_source_summaries_project",
            "gr_source_summaries",
            "CREATE INDEX IF NOT EXISTS idx_gr_source_summaries_project
                ON gr_source_summaries(project_id)",
        ),
        (
            "idx_knowledge_source_summaries_source",
            "gr_source_summaries",
            "CREATE INDEX IF NOT EXISTS idx_gr_source_summaries_source
                ON gr_source_summaries(source_id)",
        ),
    ];

    fn table_exists(conn: &Connection, name: &str) -> rusqlite::Result<bool> {
        conn.query_row(
            "SELECT COUNT(*) > 0 FROM sqlite_master WHERE type = 'table' AND name = ?",
            [name],
            |row| row.get(0),
        )
    }

    tracing::info!("Applying migration 65: rename_knowledge_tables_to_gr");
    conn.execute_batch("BEGIN IMMEDIATE TRANSACTION")?;
    let result = (|| -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        for (old, new) in TABLE_RENAMES {
            if table_exists(conn, old)? && !table_exists(conn, new)? {
                conn.execute_batch(&format!("ALTER TABLE {old} RENAME TO {new}"))?;
            }
        }
        for (old_index, table, create_sql) in INDEX_RENAMES {
            conn.execute_batch(&format!("DROP INDEX IF EXISTS {old_index}"))?;
            if table_exists(conn, table)? {
                execute_migration_sql(conn, create_sql)?;
            }
        }
        conn.execute(
            "UPDATE projects SET project_type = 'gr' WHERE project_type = 'knowledge'",
            [],
        )?;
        conn.execute(
            "INSERT INTO migrations (id, name, applied_at) VALUES (?, ?, ?)",
            rusqlite::params![
                65,
                "rename_knowledge_tables_to_gr",
                chrono::Utc::now().timestamp()
            ],
        )?;
        Ok(())
    })();
    match result {
        Ok(()) => conn.execute_batch("COMMIT")?,
        Err(error) => {
            let _ = conn.execute_batch("ROLLBACK");
            return Err(error);
        }
    }

    Ok(())
}

fn apply_gr_fts_migration(
    conn: &Connection,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let applied: bool = conn.query_row(
        "SELECT COUNT(*) > 0 FROM migrations WHERE id = ?",
        [56],
        |row| row.get(0),
    )?;

    if applied {
        return Ok(());
    }

    tracing::info!("Applying migration 56: add_knowledge_chunks_fts5");
    conn.execute_batch("BEGIN IMMEDIATE TRANSACTION")?;
    let result = (|| -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let now = chrono::Utc::now().to_rfc3339();
        // GR_CHUNKS_FTS_SQL creates the FTS table under its current name
        // (`gr_chunks_fts`), so on fresh databases this migration writes the
        // new name directly and migration 65's rename no-ops. The base
        // `knowledge_chunks` table still carries its historical name at this
        // point in the sequence; migration 65 renames it afterwards.
        let fts_status = match execute_migration_sql(conn, GR_CHUNKS_FTS_SQL) {
            Ok(()) => {
                conn.execute("DELETE FROM gr_chunks_fts", [])?;
                conn.execute(
                    "INSERT INTO gr_chunks_fts (
                        rowid, chunk_id, project_id, source_id, title, locator, content
                    )
                    SELECT rowid, id, project_id, source_id, title, locator, content
                    FROM knowledge_chunks",
                    [],
                )?;
                "ready"
            }
            Err(error) if is_missing_fts5_error(&error) => {
                tracing::warn!(
                    "SQLite FTS5 is unavailable; Grounded Research will use lexical fallback: {}",
                    error
                );
                "unavailable"
            }
            Err(error) => return Err(Box::new(error)),
        };

        conn.execute(
            "INSERT OR REPLACE INTO knowledge_indexes (
                id, project_id, index_kind, model, status, created_at, updated_at
            )
            SELECT
                'kidx_' || id || '_fts5_bm25',
                id,
                'fts5_bm25',
                'sqlite_fts5',
                ?1,
                ?2,
                ?2
            FROM projects",
            rusqlite::params![fts_status, now],
        )?;
        conn.execute(
            "INSERT INTO migrations (id, name, applied_at) VALUES (?, ?, ?)",
            rusqlite::params![
                56,
                "add_knowledge_chunks_fts5",
                chrono::Utc::now().timestamp()
            ],
        )?;
        Ok(())
    })();
    match result {
        Ok(()) => conn.execute_batch("COMMIT")?,
        Err(error) => {
            let _ = conn.execute_batch("ROLLBACK");
            return Err(error);
        }
    }

    Ok(())
}

fn apply_conversation_ledger_event_spine_migration(
    conn: &Connection,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let applied: bool = conn.query_row(
        "SELECT COUNT(*) > 0 FROM migrations WHERE id = ?",
        [57],
        |row| row.get(0),
    )?;
    if applied {
        return Ok(());
    }

    tracing::info!("Applying migration 57: create_conversation_ledger_event_spine");
    conn.execute_batch("BEGIN IMMEDIATE TRANSACTION")?;
    let result = (|| -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        for sql in CONVERSATION_LEDGER_EVENT_SPINE_SQL {
            execute_migration_sql(conn, sql)?;
        }
        // Live domain code inside a migration. See the FROZEN note on
        // `backfill_existing_conversation_ledger_conn`: changing its
        // behaviour changes what migration 57 produces for anyone who has
        // not yet run it.
        crate::conversation::ledger::backfill_existing_conversation_ledger_conn(conn)?;
        conn.execute(
            "INSERT INTO migrations (id, name, applied_at) VALUES (?, ?, ?)",
            rusqlite::params![
                57,
                "create_conversation_ledger_event_spine",
                chrono::Utc::now().timestamp()
            ],
        )?;
        Ok(())
    })();
    match result {
        Ok(()) => conn.execute_batch("COMMIT")?,
        Err(error) => {
            let _ = conn.execute_batch("ROLLBACK");
            return Err(error);
        }
    }

    Ok(())
}

fn apply_migration(
    conn: &Connection,
    id: i32,
    name: &str,
    sql: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    // Check if migration already applied
    let applied: bool = conn.query_row(
        "SELECT COUNT(*) > 0 FROM migrations WHERE id = ?",
        [id],
        |row| row.get(0),
    )?;

    if !applied {
        tracing::info!("Applying migration {}: {}", id, name);
        conn.execute_batch("BEGIN IMMEDIATE TRANSACTION")?;
        let result = (|| -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
            execute_migration_sql(conn, sql)?;
            conn.execute(
                "INSERT INTO migrations (id, name, applied_at) VALUES (?, ?, ?)",
                rusqlite::params![id, name, chrono::Utc::now().timestamp()],
            )?;
            Ok(())
        })();
        match result {
            Ok(()) => conn.execute_batch("COMMIT")?,
            Err(error) => {
                let _ = conn.execute_batch("ROLLBACK");
                return Err(error);
            }
        }
    }

    Ok(())
}

fn apply_migration_multi(
    conn: &Connection,
    id: i32,
    name: &str,
    sqls: &[&str],
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let applied: bool = conn.query_row(
        "SELECT COUNT(*) > 0 FROM migrations WHERE id = ?",
        [id],
        |row| row.get(0),
    )?;

    if !applied {
        tracing::info!("Applying migration {}: {}", id, name);
        conn.execute_batch("BEGIN IMMEDIATE TRANSACTION")?;
        let result = (|| -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
            for sql in sqls {
                execute_migration_sql(conn, sql)?;
            }
            conn.execute(
                "INSERT INTO migrations (id, name, applied_at) VALUES (?, ?, ?)",
                rusqlite::params![id, name, chrono::Utc::now().timestamp()],
            )?;
            Ok(())
        })();
        match result {
            Ok(()) => conn.execute_batch("COMMIT")?,
            Err(error) => {
                let _ = conn.execute_batch("ROLLBACK");
                return Err(error);
            }
        }
    }

    Ok(())
}

fn apply_legacy_resource_policy_table_migration(
    conn: &Connection,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let applied: bool = conn.query_row(
        "SELECT COUNT(*) > 0 FROM migrations WHERE id = ?",
        [47],
        |row| row.get(0),
    )?;

    if applied {
        return Ok(());
    }

    tracing::info!("Applying migration 47: migrate_legacy_resource_policies");
    conn.execute_batch("BEGIN IMMEDIATE TRANSACTION")?;
    let result = (|| -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        for sql in RESOURCE_POLICIES_SCHEMA_SQL {
            execute_migration_sql(conn, sql)?;
        }

        if sqlite_table_exists(conn, "cody_resource_policies")? {
            conn.execute(
                "INSERT OR IGNORE INTO resource_policies
                 (id, kind, effect, pattern, created_at)
                 SELECT id, kind, effect, pattern, created_at
                 FROM cody_resource_policies",
                [],
            )?;
            conn.execute("DROP TABLE cody_resource_policies", [])?;
        }

        conn.execute(
            "INSERT INTO migrations (id, name, applied_at) VALUES (?, ?, ?)",
            rusqlite::params![
                47,
                "migrate_legacy_resource_policies",
                chrono::Utc::now().timestamp()
            ],
        )?;
        Ok(())
    })();
    match result {
        Ok(()) => conn.execute_batch("COMMIT")?,
        Err(error) => {
            let _ = conn.execute_batch("ROLLBACK");
            return Err(error);
        }
    }

    Ok(())
}

fn apply_grounded_research_session_surface_migration(
    conn: &Connection,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let applied: bool = conn.query_row(
        "SELECT COUNT(*) > 0 FROM migrations WHERE id = ?",
        [53],
        |row| row.get(0),
    )?;
    if applied {
        return Ok(());
    }

    tracing::info!("Applying migration 53: fold_legacy_surfaces_into_workroom");
    conn.execute_batch("BEGIN IMMEDIATE TRANSACTION")?;
    let result = (|| -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        if sqlite_table_exists(conn, "sessions")? {
            conn.execute(
                "UPDATE sessions
                 SET surface = '\"workroom\"'
                 WHERE surface IN (
                    '\"knowledge\"',
                    '\"knowledge_lm\"',
                    '\"local_coding\"',
                    '\"cody\"'
                 )",
                [],
            )?;
        }
        if sqlite_table_exists(conn, "artifact_versions")? {
            conn.execute(
                "UPDATE artifact_versions
                 SET surface = 'workroom'
                 WHERE surface IN ('knowledge', 'knowledge_lm', 'local_coding', 'cody')",
                [],
            )?;
        }
        if sqlite_table_exists(conn, "context_ledger_events")? {
            conn.execute(
                "UPDATE context_ledger_events
                 SET surface = 'workroom'
                 WHERE surface IN ('knowledge', 'knowledge_lm', 'local_coding', 'cody')",
                [],
            )?;
        }
        if sqlite_table_exists(conn, "surface_run_feedback")? {
            conn.execute(
                "UPDATE surface_run_feedback
                 SET surface = 'workroom'
                 WHERE surface IN ('knowledge', 'knowledge_lm', 'local_coding', 'cody')",
                [],
            )?;
        }
        if sqlite_table_exists(conn, "agent_feedback")? {
            conn.execute(
                "UPDATE agent_feedback
                 SET surface = 'workroom'
                 WHERE surface IN ('knowledge', 'knowledge_lm', 'local_coding', 'cody')",
                [],
            )?;
        }
        if sqlite_table_exists(conn, "work_tree_nodes")? {
            conn.execute(
                "UPDATE work_tree_nodes
                 SET surface = 'workroom',
                     scope_key = CASE
                        WHEN project_id IS NOT NULL AND project_id != ''
                            THEN 'workroom:project:' || project_id
                        WHEN session_id IS NOT NULL AND session_id != ''
                            THEN 'workroom:session:' || session_id
                        ELSE 'workroom:global'
                     END
                 WHERE surface IN ('knowledge', 'knowledge_lm', 'local_coding', 'cody')",
                [],
            )?;
        }
        if sqlite_table_exists(conn, "work_tree_annotations")? {
            conn.execute(
                "UPDATE work_tree_annotations
                 SET surface = 'workroom'
                 WHERE surface IN ('knowledge', 'knowledge_lm', 'local_coding', 'cody')",
                [],
            )?;
        }
        if sqlite_table_exists(conn, "work_tree_active_leaf")? {
            conn.execute(
                "DELETE FROM work_tree_active_leaf
                 WHERE surface IN ('knowledge', 'knowledge_lm', 'local_coding', 'cody')
                   AND EXISTS (
                     SELECT 1
                     FROM work_tree_active_leaf AS canonical
                     WHERE canonical.scope_key = CASE
                        WHEN work_tree_active_leaf.project_id IS NOT NULL
                            AND work_tree_active_leaf.project_id != ''
                            THEN 'workroom:project:' || work_tree_active_leaf.project_id
                        WHEN work_tree_active_leaf.session_id IS NOT NULL
                            AND work_tree_active_leaf.session_id != ''
                            THEN 'workroom:session:' || work_tree_active_leaf.session_id
                        ELSE 'workroom:global'
                     END
                   )",
                [],
            )?;
            conn.execute(
                "UPDATE work_tree_active_leaf
                 SET surface = 'workroom',
                     scope_key = CASE
                        WHEN project_id IS NOT NULL AND project_id != ''
                            THEN 'workroom:project:' || project_id
                        WHEN session_id IS NOT NULL AND session_id != ''
                            THEN 'workroom:session:' || session_id
                        ELSE 'workroom:global'
                     END
                 WHERE surface IN ('knowledge', 'knowledge_lm', 'local_coding', 'cody')",
                [],
            )?;
        }
        conn.execute(
            "INSERT INTO migrations (id, name, applied_at) VALUES (?, ?, ?)",
            rusqlite::params![
                53,
                "fold_legacy_surfaces_into_workroom",
                chrono::Utc::now().timestamp()
            ],
        )?;
        Ok(())
    })();
    match result {
        Ok(()) => conn.execute_batch("COMMIT")?,
        Err(error) => {
            let _ = conn.execute_batch("ROLLBACK");
            return Err(error);
        }
    }

    Ok(())
}

fn sqlite_table_exists(conn: &Connection, table_name: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM sqlite_master
            WHERE type = 'table' AND name = ?1
        )",
        [table_name],
        |row| row.get(0),
    )
}

fn execute_migration_sql(conn: &Connection, sql: &str) -> rusqlite::Result<()> {
    match conn.execute(sql, []) {
        Ok(_) => Ok(()),
        Err(error) if is_duplicate_add_column(sql, &error) => {
            tracing::warn!(
                "Migration column already exists; continuing so partially applied migrations can recover: {}",
                compact_sql(sql)
            );
            Ok(())
        }
        Err(error) => Err(error),
    }
}

fn is_duplicate_add_column(sql: &str, error: &rusqlite::Error) -> bool {
    let normalized = sql.trim_start().to_ascii_lowercase();
    normalized.starts_with("alter table")
        && normalized.contains(" add column ")
        && error
            .to_string()
            .to_ascii_lowercase()
            .contains("duplicate column")
}

fn compact_sql(sql: &str) -> String {
    sql.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_test_harness_guard_fires_inside_cargo_test() {
        // This test process IS a cargo test harness, so the detector must
        // fire here. If cargo ever moves harness binaries again, this fails
        // and the guard in get_db_path must be re-derived — silently losing
        // it would let a future test with an AppHandle open the developer's
        // real database.
        assert!(running_in_cargo_test_harness());
    }

    #[test]
    fn the_test_harness_guard_knows_both_cargo_layouts() {
        for harness in [
            // Unit, then integration, in the `deps` layout.
            "/w/target/debug/deps/glasswork_lib-23b1f34fed31ddba",
            "/w/target/release/deps/contract_locks-a3ede0b285574456",
            r"C:\w\target\debug\deps\glasswork_lib-23b1f34fed31ddba.exe",
            r"C:\w\target\debug\deps\contract_locks-a3ede0b285574456.exe",
            // The same in the `build` layout.
            "/w/target/debug/build/glasswork/23b1f34fed31ddba/out/glasswork_lib-23b1f34fed31ddba",
            "/w/target/release/build/glasswork/a3ede0b285574456/out/contract_locks-a3ede0b285574456",
            r"C:\w\target\debug\build\glasswork\23b1f34fed31ddba\out\glasswork_lib-23b1f34fed31ddba.exe",
            r"C:\w\target\debug\build\glasswork\a3ede0b285574456\out\contract_locks-a3ede0b285574456.exe",
        ] {
            assert!(is_cargo_test_harness_path(harness), "{harness}");
        }
    }

    #[test]
    fn the_test_harness_guard_never_matches_the_app() {
        for app in [
            // Packaged.
            "/Applications/GlassWork.app/Contents/MacOS/glasswork",
            "/usr/bin/glasswork",
            "/tmp/.mount_GlassWabc123/usr/bin/glasswork",
            r"C:\Users\a\AppData\Local\GlassWork\glasswork.exe",
            // `tauri dev`, and a local release build.
            "/w/target/debug/glasswork",
            "/w/target/aarch64-apple-darwin/release/glasswork",
            r"C:\w\target\debug\glasswork.exe",
            // The app where the `build` layout links it, before cargo
            // places it in `target/<profile>`.
            "/w/target/debug/build/glasswork/876c5199760ca13a/out/glasswork",
            r"C:\w\target\debug\build\glasswork\876c5199760ca13a\out\glasswork.exe",
            // Installed under folders that only resemble cargo's.
            "/home/a/build/glasswork/1.0/out/glasswork",
            "/home/a/out/glasswork",
            "/home/a/deps/glasswork",
            "glasswork",
            "",
        ] {
            assert!(!is_cargo_test_harness_path(app), "{app}");
        }
    }

    /// `Connection::execute` once ran the first statement and dropped the
    /// rest, so half a migration could be stamped as applied. rusqlite now
    /// refuses the tail; this pins that refusal here, where a dependency
    /// change or a switch to `execute_batch` would otherwise lose it unseen.
    #[test]
    fn a_migration_step_holding_two_statements_is_refused_whole() {
        let conn = Connection::open_in_memory().unwrap();
        let error = execute_migration_sql(&conn, "CREATE TABLE a (x); CREATE TABLE b (y);")
            .expect_err("a second statement must not be dropped in silence");
        assert!(error.to_string().contains("Multiple statements"), "{error}");
        let tables: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name IN ('a', 'b')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(tables, 0, "a refused step applies none of its statements");
    }

    #[test]
    fn auto_compact_requires_both_thresholds() {
        const MB: u64 = 1024 * 1024;
        // Under the absolute floor, even at 100% dead.
        assert!(!should_auto_compact(40 * MB, 40 * MB));
        // Over the floor but under the 25% share.
        assert!(!should_auto_compact(1000 * MB, 60 * MB));
        // Both thresholds passed.
        assert!(should_auto_compact(200 * MB, 60 * MB));
    }

    #[test]
    fn compact_stats_reports_freelist_and_vacuum_clears_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let conn = Connection::open(dir.path().join("compact.db")).expect("open db");
        conn.execute("CREATE TABLE blobs (body BLOB NOT NULL)", [])
            .expect("create table");
        let blob = vec![0u8; 64 * 1024];
        for _ in 0..32 {
            conn.execute("INSERT INTO blobs (body) VALUES (?1)", [&blob])
                .expect("insert blob");
        }
        conn.execute("DELETE FROM blobs", []).expect("delete blobs");

        let (file_bytes, dead_bytes) = compact_stats(&conn).expect("stats");
        assert!(dead_bytes > 0, "deletes must land on the freelist");
        assert!(file_bytes >= dead_bytes);

        conn.execute_batch("VACUUM").expect("vacuum");
        let (after_file, after_dead) = compact_stats(&conn).expect("stats after");
        assert_eq!(after_dead, 0, "vacuum must clear the freelist");
        assert!(after_file < file_bytes, "vacuum must shrink the file");
    }

    #[test]
    fn db_operation_commits_successful_work_left_in_a_transaction() {
        let conn = Connection::open_in_memory().expect("open db");
        conn.execute("CREATE TABLE values_table (value TEXT NOT NULL)", [])
            .expect("create table");

        run_db_operation(&conn, |conn| {
            conn.execute_batch("BEGIN IMMEDIATE")?;
            conn.execute("INSERT INTO values_table (value) VALUES ('durable')", [])?;
            Ok(())
        })
        .expect("operation commits");

        assert!(conn.is_autocommit());
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM values_table", [], |row| row.get(0))
            .expect("count values");
        assert_eq!(count, 1);
    }

    #[test]
    fn db_operation_rolls_back_failed_work_left_in_a_transaction() {
        let conn = Connection::open_in_memory().expect("open db");
        conn.execute("CREATE TABLE values_table (value TEXT NOT NULL)", [])
            .expect("create table");

        let result = run_db_operation(&conn, |conn| {
            conn.execute_batch("BEGIN IMMEDIATE")?;
            conn.execute("INSERT INTO values_table (value) VALUES ('temporary')", [])?;
            Err::<(), Box<dyn std::error::Error + Send + Sync>>("operation failed".into())
        });

        assert!(result.is_err());
        assert!(conn.is_autocommit());
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM values_table", [], |row| row.get(0))
            .expect("count values");
        assert_eq!(count, 0);
    }

    #[test]
    fn latest_migration_id_matches_run_migrations() {
        let conn = Connection::open_in_memory().expect("open db");
        run_migrations(&conn).expect("migrations");
        let max_applied: i64 = conn
            .query_row("SELECT MAX(id) FROM migrations", [], |row| row.get(0))
            .expect("max migration id");
        assert_eq!(
            max_applied, LATEST_MIGRATION_ID,
            "bump LATEST_MIGRATION_ID with every new migration, or the \
             pre-migration backup stops firing for it"
        );
    }

    /// A stored pdf_edit policy (the user's own choice) survives the
    /// cutover on the tools that write; a policy already saved for a
    /// successor wins; the reads keep their defaults; no row names the
    /// retired tool afterwards.
    #[test]
    fn migration_76_moves_a_stored_pdf_edit_policy_to_the_pdf_writers() {
        let conn = Connection::open_in_memory().expect("open db");
        run_migrations(&conn).expect("migrations");
        conn.execute("DELETE FROM migrations WHERE id = 76", [])
            .expect("unapply 76");
        conn.execute(
            "INSERT INTO trust_policies (tool_name, policy, updated_at) VALUES
             ('pdf_edit', 'never', 7), ('save_pdf', 'alwaysAsk', 9)",
            [],
        )
        .expect("seed policies");
        run_migrations(&conn).expect("migration 76");
        let mut stored: Vec<(String, String)> = conn
            .prepare("SELECT tool_name, policy FROM trust_policies ORDER BY tool_name")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        stored.retain(|(tool, _)| tool.contains("pdf"));
        assert_eq!(
            stored,
            [
                ("apply_pdf_edits".to_string(), "never".to_string()),
                ("pdf_export".to_string(), "never".to_string()),
                ("save_pdf".to_string(), "alwaysAsk".to_string()),
            ]
        );
    }

    fn seed_migrations_db(db_path: &Path, max_id: i64) {
        let conn = Connection::open(db_path).expect("open db");
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS migrations (
                id INTEGER PRIMARY KEY,
                name TEXT NOT NULL,
                applied_at INTEGER NOT NULL
            )",
        )
        .expect("create migrations table");
        conn.execute(
            "INSERT INTO migrations (id, name, applied_at) VALUES (?, 'seeded', 0)",
            [max_id],
        )
        .expect("seed migration row");
    }

    fn list_backups(backup_dir: &Path) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(backup_dir) else {
            return Vec::new();
        };
        entries
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .filter(|name| name.starts_with("glasswork.pre-migration."))
            .collect()
    }

    #[test]
    fn release_safety_migration_backup_restores_committed_wal_pages() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("glasswork.db");
        seed_migrations_db(&path, 73);
        let writer = Connection::open(&path).unwrap();
        writer.pragma_update(None, "journal_mode", "WAL").unwrap();
        writer.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
        writer.execute_batch("CREATE TABLE saved_work (value TEXT); INSERT INTO saved_work VALUES ('committed before crash');").unwrap();
        // Keeping this connection open retains the same committed WAL pages
        // that an abruptly killed process leaves for startup to recover.
        assert!(path.with_extension("db-wal").metadata().unwrap().len() > 0);
        create_pre_migration_backup(&path, "test", 74).unwrap();
        let backups = list_backups(&dir.path().join("backups"));
        assert_eq!(backups.len(), 1);
        let restored = Connection::open(dir.path().join("backups").join(&backups[0])).unwrap();
        assert_eq!(
            restored
                .query_row("SELECT value FROM saved_work", [], |row| row
                    .get::<_, String>(0))
                .unwrap(),
            "committed before crash"
        );
        assert_eq!(
            restored
                .query_row("PRAGMA integrity_check", [], |row| row.get::<_, String>(0))
                .unwrap(),
            "ok"
        );
    }

    #[test]
    fn release_safety_newer_database_is_unchanged_before_backup_or_migration() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("glasswork.db");
        seed_migrations_db(&path, LATEST_MIGRATION_ID + 1);
        let before = std::fs::read(&path).unwrap();
        let error = create_pre_migration_backup(&path, "old", LATEST_MIGRATION_ID).unwrap_err();
        assert!(error.to_string().contains("newer GlassWork version"));
        assert!(!dir.path().join("backups").exists());
        let conn = Connection::open(&path).unwrap();
        assert!(run_migrations(&conn).is_err());
        drop(conn);
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn release_safety_missing_migration_snapshot_blocks_retry_without_touching_database() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("glasswork.db");
        seed_migrations_db(&path, 73);
        create_pre_migration_backup(&path, "test", 74).unwrap();
        let marker = dir.path().join("backups/pre-migration-test-to-74.complete");
        let backup = std::fs::read_to_string(&marker).unwrap();
        std::fs::remove_file(&backup).unwrap();
        let before = std::fs::read(&path).unwrap();
        let error = create_pre_migration_backup(&path, "test", 74)
            .unwrap_err()
            .to_string();
        assert!(error.contains("refusing to migrate"), "{error}");
        // SQLite regards an empty file as an empty database with quick_check
        // "ok"; it is not the previously written recovery snapshot.
        std::fs::write(&backup, b"").unwrap();
        assert!(create_pre_migration_backup(&path, "test", 74).is_err());
        std::fs::write(&backup, b"damaged snapshot").unwrap();
        assert!(create_pre_migration_backup(&path, "test", 74).is_err());
        assert_eq!(std::fs::read(path).unwrap(), before);
    }

    #[test]
    fn release_safety_database_lock_has_one_owner_and_releases_without_unlinking() {
        use std::sync::{Arc, Barrier};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("glasswork.db");
        let start = Arc::new(Barrier::new(8));
        let finish = Arc::new(Barrier::new(8));
        let workers: Vec<_> = (0..8)
            .map(|_| {
                let path = path.clone();
                let start = start.clone();
                let finish = finish.clone();
                std::thread::spawn(move || {
                    start.wait();
                    let ownership = acquire_app_data_lock(&path);
                    let won = ownership.is_ok();
                    finish.wait(); // Keep the winning handle held while every rival tries.
                    drop(ownership);
                    won
                })
            })
            .collect();
        assert_eq!(
            workers
                .into_iter()
                .map(|worker| worker.join().unwrap())
                .filter(|won| *won)
                .count(),
            1
        );
        let marker = path.with_file_name("glasswork.lock");
        assert!(
            marker.exists(),
            "release must never unlink another contender's lock inode"
        );
        let owner = acquire_app_data_lock(&path).unwrap();
        let bytes = std::fs::read(&marker).unwrap();
        assert!(acquire_app_data_lock(&path).is_err());
        assert_eq!(
            std::fs::read(&marker).unwrap(),
            bytes,
            "a failed contender must not change the ownership marker"
        );
        drop(owner);
        assert!(
            acquire_app_data_lock(&path).is_ok(),
            "released ownership is reclaimable without stale-file deletion"
        );
    }

    #[test]
    fn second_pending_migration_under_same_version_gets_second_backup() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("glasswork.db");
        let backup_dir = dir.path().join("backups");
        seed_migrations_db(&db_path, 68);

        // Migration 69 is pending: back up.
        create_pre_migration_backup(&db_path, "1.1.0", 69).expect("first backup");
        assert_eq!(list_backups(&backup_dir).len(), 1);
        assert!(backup_dir
            .join("pre-migration-1.1.0-to-69.complete")
            .exists());

        // Same target again (relaunch after a failed migration): the marker
        // suppresses a duplicate.
        create_pre_migration_backup(&db_path, "1.1.0", 69).expect("repeat run");
        assert_eq!(list_backups(&backup_dir).len(), 1);

        // 69 lands, then migration 70 arrives under the same app version.
        seed_migrations_db(&db_path, 69);
        create_pre_migration_backup(&db_path, "1.1.0", 70).expect("second backup");
        assert_eq!(list_backups(&backup_dir).len(), 2);
        assert!(backup_dir
            .join("pre-migration-1.1.0-to-70.complete")
            .exists());
    }

    #[test]
    fn no_backup_when_no_migration_is_pending() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("glasswork.db");
        seed_migrations_db(&db_path, 69);

        create_pre_migration_backup(&db_path, "1.1.0", 69).expect("run");
        assert!(!dir.path().join("backups").exists());
    }

    #[test]
    fn release_safety_backup_retention_keeps_each_full_release_and_unknown_files() {
        let dir = tempfile::tempdir().unwrap();
        let keep = [
            "glasswork.pre-migration.1.1.0.20250101T000000Z.db",
            "glasswork.pre-migration.1.1.1-to-73.20250102T000000Z.db",
            "glasswork.pre-migration.1.2.0-to-74.20250103T000000Z.db",
            "glasswork.pre-migration.1.2.0-beta.1-to-74.20250103T000000Z.db",
            "glasswork.pre-migration.1.2.0-to-bad.20250103T000000Z.db",
            "glasswork.pre-migration.1.2.0-to-74.invalid.db",
            "glasswork.pre-migration.not-a-version.20250103T000000Z.db",
            "glasswork.pre-migration.unrecognized.db",
        ];
        let old = "glasswork.pre-migration.1.2.0-to-73.20250101T000000Z.db";
        for name in keep.iter().copied().chain(std::iter::once(old)) {
            let path = dir.path().join(name);
            std::fs::write(&path, name).unwrap();
            std::fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(
                    std::time::SystemTime::UNIX_EPOCH
                        + std::time::Duration::from_secs(if name == old { 1 } else { 2 }),
                )
                .unwrap();
        }
        prune_old_backups(dir.path(), 0).unwrap();
        assert!(
            !dir.path().join(old).exists(),
            "older dev backup should consume the extras budget"
        );
        for name in keep {
            assert_eq!(
                std::fs::read_to_string(dir.path().join(name)).unwrap(),
                name,
                "each full version and malformed file must survive: {name}"
            );
        }
    }

    #[test]
    fn prune_groups_new_and_legacy_backup_names_by_version() {
        let dir = tempfile::tempdir().expect("tempdir");
        let backup_dir = dir.path();

        let touch = |name: &str, mtime_secs: u64| {
            let path = backup_dir.join(name);
            std::fs::write(&path, b"backup").expect("write backup");
            std::fs::File::options()
                .write(true)
                .open(&path)
                .expect("open backup")
                .set_modified(
                    std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(mtime_secs),
                )
                .expect("set mtime");
        };

        touch("glasswork.pre-migration.0.9.0.20250101T000000Z.db", 1_000);
        touch(
            "glasswork.pre-migration.1.1.0-to-69.20260801T000000Z.db",
            2_000,
        );
        touch(
            "glasswork.pre-migration.1.1.0-to-70.20260808T000000Z.db",
            3_000,
        );

        // keep = 0 isolates pass 1: only the newest backup per extracted
        // version survives, across both filename formats.
        prune_old_backups(backup_dir, 0).expect("prune");

        let mut remaining = list_backups(backup_dir);
        remaining.sort();
        assert_eq!(
            remaining,
            vec![
                "glasswork.pre-migration.0.9.0.20250101T000000Z.db".to_string(),
                "glasswork.pre-migration.1.1.0-to-70.20260808T000000Z.db".to_string(),
            ]
        );
    }
}
