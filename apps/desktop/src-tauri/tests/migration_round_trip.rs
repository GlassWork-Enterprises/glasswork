//! Migration safety harness — Block 4 of the tech-debt push.
//!
//! Goal: a CI-grade smoke test that catches "the next migration broke
//! something" before it hits a user. We run every migration in order on
//! a freshly created in-memory SQLite, then on a synthetic
//! pre-migration snapshot, asserting:
//!
//! 1. All migrations apply cleanly with no SQLite errors.
//! 2. Every expected table is present at the end.
//! 3. The `migrations` table records each migration ID.
//! 4. Re-running on an already-migrated DB is idempotent (no errors,
//!    no double-apply).
//! 5. Pre-migration data survives the migration sequence (we insert a
//!    row into an early-migration table and read it back at the end).

use rusqlite::Connection;

fn fresh_db() -> Connection {
    Connection::open_in_memory().expect("failed to open in-memory sqlite")
}

/// Child columns that migration 79 indexes, by the era that created them. A
/// synthetic snapshot that stamps an era as applied must hold its columns.
const PRE_LEDGER_CHILDREN: &[(&str, &str)] = &[
    ("sessions", "project_id"),
    ("messages", "session_id"),
    ("conversations", "session_id"),
    ("execution_traces", "session_id"),
    ("workroom_artifacts", "action_id"),
];
const LEDGER_CHILDREN: &[(&str, &str)] = &[
    ("thread_messages", "retry_of_message_id"),
    ("thread_runs", "assistant_message_id"),
    ("thread_runs", "user_message_id"),
    ("run_events", "parent_event_id"),
    ("conversation_ledger_events", "causal_event_id"),
    ("conversation_ledger_events", "parent_event_id"),
    ("thread_branches", "active_leaf_message_id"),
    ("thread_branches", "forked_from_message_id"),
    ("thread_branches", "root_message_id"),
    ("thread_branches", "parent_branch_id"),
];

/// Add the columns a snapshot does not already declare.
fn seed_foreign_key_children(conn: &Connection, children: &[(&str, &str)]) {
    for (table, column) in children {
        conn.execute_batch(&format!(
            "CREATE TABLE IF NOT EXISTS {table} (id TEXT PRIMARY KEY)"
        ))
        .expect("seed child table");
        let declared: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2)",
                [table, column],
                |row| row.get(0),
            )
            .unwrap();
        if !declared {
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} TEXT"))
                .expect("seed child column");
        }
    }
}

#[test]
fn all_migrations_apply_cleanly_on_fresh_db() {
    let conn = fresh_db();
    glasswork_lib::storage::db::run_migrations(&conn).expect("migrations failed");

    // Sanity check: a sampling of tables that must exist after running
    // every current migration. Picked across the migration timeline so
    // a regression in any of them surfaces.
    let expected_tables: &[&str] = &[
        "sessions",
        "settings",
        "messages",
        "trust_policies",
        "trust_audit",
        "conversations",
        "projects",
        "file_changes",
        "telegram_chats",
        "execution_traces",
        "messaging_chats",
        "gr_sources",
        "gr_pages",
        "gr_memos",
        "gr_chunks",
        "gr_source_policies",
        "gr_chunk_embeddings",
        "resource_policies",
        "agent_run_feedback",
        "workroom_tasks",
        "workroom_actions",
        "workroom_artifacts",
        "workroom_project_instructions",
        "workroom_task_events",
        "gr_source_sets",
        "gr_comments",
        "surface_run_feedback",
        "trusted_sources",
        "project_memory",
        // Migration 63 replaced the dead scheduled_executions and
        // connector_instances tables with the shipped features' tables.
        "mcp_servers",
        "routines",
        "routine_runs",
        "workroom_threads",
        "thread_messages",
        "thread_runs",
        "run_events",
        "tool_calls",
        "thread_context_snapshots",
        "thread_outputs",
        "source_refs",
        "citations",
        "workbench_sessions",
        "workbench_events",
        "tool_result_handles",
    ];
    for table in expected_tables {
        let exists: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
                [table],
                |row| row.get(0),
            )
            .unwrap_or(0);
        assert_eq!(
            exists, 1,
            "table `{table}` is missing after running all migrations"
        );
    }

    // Migration 71 drops the dead skill/workflow tables that migrations
    // 2, 3, and 9 created; migration 77 drops migration 69's per-project
    // connector selection.
    for table in [
        "skills",
        "workflows",
        "workflow_history",
        "project_connectors",
    ] {
        let exists: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
                [table],
                |row| row.get(0),
            )
            .unwrap_or(0);
        assert_eq!(
            exists, 0,
            "dead table `{table}` still exists after running all migrations"
        );
    }
}

/// Connectors are global (2026-10-04): an install that narrowed a project
/// to some connectors loses that selection, and its index, on upgrade.
#[test]
fn migration_77_drops_project_connector_selection_on_an_upgraded_db() {
    let conn = fresh_db();
    conn.pragma_update(None, "foreign_keys", "ON")
        .expect("enable foreign keys");
    glasswork_lib::storage::db::run_migrations(&conn).expect("initial migrations failed");

    // Recreate the pre-77 state: migration 69's table and index, holding
    // a project's selection.
    conn.execute("DELETE FROM migrations WHERE id = 77", [])
        .expect("remove migration marker");
    conn.execute_batch(
        r#"
        CREATE TABLE project_connectors (
            project_id TEXT NOT NULL,
            server_id TEXT NOT NULL,
            PRIMARY KEY (project_id, server_id)
        );
        CREATE INDEX idx_project_connectors_project
            ON project_connectors(project_id);
        INSERT INTO project_connectors (project_id, server_id)
            VALUES ('project-1', 'github');
    "#,
    )
    .expect("restore the pre-77 selection table");

    glasswork_lib::storage::db::run_migrations(&conn).expect("migration 77 failed");

    let leftovers: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master
             WHERE name IN ('project_connectors', 'idx_project_connectors_project')",
            [],
            |row| row.get(0),
        )
        .expect("query schema");
    assert_eq!(
        leftovers, 0,
        "project connector selection survived migration 77"
    );
    let recorded: i64 = conn
        .query_row("SELECT count(*) FROM migrations WHERE id = 77", [], |row| {
            row.get(0)
        })
        .expect("query migration marker");
    assert_eq!(recorded, 1);
}

#[test]
fn dead_skill_and_workflow_tables_drop_with_data_and_foreign_keys_on() {
    let conn = fresh_db();
    // Production runs migrations with foreign-key enforcement on
    // (configure_connection), so the drop order must survive it.
    conn.pragma_update(None, "foreign_keys", "ON")
        .expect("enable foreign keys");
    glasswork_lib::storage::db::run_migrations(&conn).expect("initial migrations failed");

    // Recreate the exact pre-71 state from an already-current database:
    // the original tables from migrations 2, 3, and 9, populated the way
    // a long-lived install could be (real installs hold rows written by
    // the legacy full app before its skill/workflow systems were deleted).
    conn.execute("DELETE FROM migrations WHERE id = 71", [])
        .expect("remove migration marker");
    conn.execute_batch(
        r#"
        CREATE TABLE skills (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            description TEXT NOT NULL,
            trigger_json TEXT NOT NULL,
            implementation_json TEXT NOT NULL,
            parameters_json TEXT NOT NULL,
            enabled INTEGER NOT NULL DEFAULT 1,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE TABLE workflows (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            description TEXT NOT NULL,
            trigger_json TEXT NOT NULL,
            steps_json TEXT NOT NULL,
            enabled INTEGER NOT NULL DEFAULT 1,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE TABLE workflow_history (
            id TEXT PRIMARY KEY,
            workflow_id TEXT NOT NULL,
            status TEXT NOT NULL,
            started_at INTEGER NOT NULL,
            completed_at INTEGER,
            steps_json TEXT NOT NULL,
            error TEXT,
            FOREIGN KEY (workflow_id) REFERENCES workflows(id) ON DELETE CASCADE
        );
        INSERT INTO skills
            (id, name, description, trigger_json, implementation_json,
             parameters_json, created_at, updated_at)
            VALUES ('skill-1', 'Principles', 'legacy prompt skill',
                    '{}', '{}', '[]', 1, 1);
        INSERT INTO workflows
            (id, name, description, trigger_json, steps_json, created_at, updated_at)
            VALUES ('wf-1', 'Legacy workflow', 'dead', '{}', '[]', 1, 1);
        INSERT INTO workflow_history
            (id, workflow_id, status, started_at, steps_json)
            VALUES ('run-1', 'wf-1', 'completed', 1, '[]');
    "#,
    )
    .expect("restore pre-71 tables with data");

    glasswork_lib::storage::db::run_migrations(&conn).expect("drop migration failed");

    for table in ["skills", "workflows", "workflow_history"] {
        let exists: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
                [table],
                |row| row.get(0),
            )
            .expect("query table existence");
        assert_eq!(exists, 0, "dead table `{table}` survived migration 71");
    }
    let fk_violations: i64 = conn
        .query_row(
            "SELECT count(*) FROM pragma_foreign_key_check()",
            [],
            |row| row.get(0),
        )
        .expect("run foreign_key_check");
    assert_eq!(fk_violations, 0, "schema has dangling foreign keys");
}

#[test]
fn copilot_era_storage_rename_chain_preserves_existing_session_history() {
    let conn = fresh_db();
    glasswork_lib::storage::db::run_migrations(&conn).expect("initial migrations failed");

    // Recreate the exact pre-68 state from an already-current database so
    // the full rename chain (copilot -> workmate -> workbench) can be
    // exercised without rewriting historical migrations. Both rename
    // markers must go, or migration 70 would be skipped and the tables
    // stranded at the workmate names.
    conn.execute("DELETE FROM migrations WHERE id IN (68, 70)", [])
        .expect("remove rename migration markers");
    conn.execute_batch(
        "ALTER TABLE workbench_events RENAME TO copilot_events;
         ALTER TABLE workbench_sessions RENAME TO copilot_sessions;",
    )
    .expect("restore pre-rename table names");
    conn.execute(
        "INSERT INTO copilot_sessions (
            id, kind, title, session_json, created_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        rusqlite::params![
            "legacy-session",
            "spreadsheet",
            "Budget",
            r#"{"id":"legacy-session","title":"Budget"}"#,
            "2026-07-20T00:00:00Z",
            "2026-07-20T00:00:00Z"
        ],
    )
    .expect("insert legacy session");
    conn.execute(
        "INSERT INTO copilot_events (
            id, session_id, sequence, event_type, actor, created_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        rusqlite::params![
            "legacy-event",
            "legacy-session",
            1,
            "copilot.session_updated",
            "user",
            "2026-07-20T00:00:00Z"
        ],
    )
    .expect("insert legacy event");

    glasswork_lib::storage::db::run_migrations(&conn).expect("rename migrations failed");

    let title: String = conn
        .query_row(
            "SELECT title FROM workbench_sessions WHERE id = 'legacy-session'",
            [],
            |row| row.get(0),
        )
        .expect("renamed session remains readable");
    assert_eq!(title, "Budget");
    let event_type: String = conn
        .query_row(
            "SELECT event_type FROM workbench_events WHERE id = 'legacy-event'",
            [],
            |row| row.get(0),
        )
        .expect("renamed event remains readable");
    assert_eq!(event_type, "workbench.session_updated");

    for old_table in [
        "copilot_sessions",
        "copilot_events",
        "workmate_sessions",
        "workmate_events",
    ] {
        let exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                [old_table],
                |row| row.get(0),
            )
            .expect("query legacy table existence");
        assert_eq!(exists, 0, "legacy table {old_table} still exists");
    }
}

#[test]
fn workbench_storage_rename_preserves_existing_session_history() {
    let conn = fresh_db();
    glasswork_lib::storage::db::run_migrations(&conn).expect("initial migrations failed");

    // Recreate the exact pre-70 state from an already-current database so
    // the workmate -> workbench rename can be exercised without rewriting
    // historical migrations.
    conn.execute("DELETE FROM migrations WHERE id = 70", [])
        .expect("remove migration marker");
    conn.execute_batch(
        "ALTER TABLE workbench_events RENAME TO workmate_events;
         ALTER TABLE workbench_sessions RENAME TO workmate_sessions;",
    )
    .expect("restore pre-rename table names");
    conn.execute(
        "INSERT INTO workmate_sessions (
            id, kind, title, session_json, created_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        rusqlite::params![
            "legacy-session",
            "spreadsheet",
            "Budget",
            r#"{"id":"legacy-session","title":"Budget"}"#,
            "2026-07-20T00:00:00Z",
            "2026-07-20T00:00:00Z"
        ],
    )
    .expect("insert legacy session");
    conn.execute(
        "INSERT INTO workmate_events (
            id, session_id, sequence, event_type, actor, created_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        rusqlite::params![
            "legacy-event",
            "legacy-session",
            1,
            "workmate.session_updated",
            "user",
            "2026-07-20T00:00:00Z"
        ],
    )
    .expect("insert legacy event");

    glasswork_lib::storage::db::run_migrations(&conn).expect("rename migration failed");

    let title: String = conn
        .query_row(
            "SELECT title FROM workbench_sessions WHERE id = 'legacy-session'",
            [],
            |row| row.get(0),
        )
        .expect("renamed session remains readable");
    assert_eq!(title, "Budget");
    let event_type: String = conn
        .query_row(
            "SELECT event_type FROM workbench_events WHERE id = 'legacy-event'",
            [],
            |row| row.get(0),
        )
        .expect("renamed event remains readable");
    assert_eq!(event_type, "workbench.session_updated");

    for old_table in ["workmate_sessions", "workmate_events"] {
        let exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                [old_table],
                |row| row.get(0),
            )
            .expect("query legacy table existence");
        assert_eq!(exists, 0, "legacy table {old_table} still exists");
    }
}

#[test]
fn migrations_table_records_every_id() {
    let conn = fresh_db();
    glasswork_lib::storage::db::run_migrations(&conn).expect("migrations failed");
    let records = glasswork_lib::storage::migrations::applied_migrations(&conn)
        .expect("failed to load applied migrations");
    glasswork_lib::storage::migrations::assert_migration_history_is_sane(&records)
        .expect("migration history registry is not sane");

    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM migrations", [], |row| row.get(0))
        .unwrap();
    // We have at least 46 applied migrations as of this writing
    // (migration ID 12 remains reserved).
    assert!(
        count >= 46,
        "expected at least 46 migrations recorded, got {count}"
    );

    // IDs must be unique.
    let unique_count: i64 = conn
        .query_row("SELECT COUNT(DISTINCT id) FROM migrations", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(unique_count, count, "duplicate migration IDs detected");
    let unique_name_count: i64 = conn
        .query_row("SELECT COUNT(DISTINCT name) FROM migrations", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(
        unique_name_count, count,
        "duplicate migration names detected"
    );
}

#[test]
fn re_running_migrations_is_idempotent() {
    let conn = fresh_db();
    glasswork_lib::storage::db::run_migrations(&conn).expect("first run failed");
    let after_first: i64 = conn
        .query_row("SELECT COUNT(*) FROM migrations", [], |row| row.get(0))
        .unwrap();

    glasswork_lib::storage::db::run_migrations(&conn).expect("second run failed");
    let after_second: i64 = conn
        .query_row("SELECT COUNT(*) FROM migrations", [], |row| row.get(0))
        .unwrap();

    assert_eq!(
        after_first, after_second,
        "migrations re-applied themselves on second run"
    );
}

#[test]
fn data_survives_full_migration_sequence() {
    // Simulate "user has been on an early version with sessions data
    // and we then ship every migration through current."
    let conn = fresh_db();

    // First run: creates the sessions table (migration 1).
    glasswork_lib::storage::db::run_migrations(&conn).expect("initial migrations failed");

    // Insert a synthetic session row.
    conn.execute(
        "INSERT INTO sessions (id, name, session_type, working_directory, provider_type, provider_model, status, created_at, last_activity_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        rusqlite::params![
            "sess-1",
            "Test session",
            "chat",
            "/tmp",
            "openai",
            "gpt-4",
            "active",
            "2026-01-01T00:00:00Z",
            "2026-01-01T00:00:00Z",
        ],
    )
    .expect("failed to insert sessions row");

    // Re-run migrations — this is what would happen on the next launch.
    glasswork_lib::storage::db::run_migrations(&conn).expect("re-run failed");

    // The row must still be there.
    let preserved: String = conn
        .query_row("SELECT name FROM sessions WHERE id = 'sess-1'", [], |row| {
            row.get(0)
        })
        .expect("sessions row was lost across the migration sequence");
    assert_eq!(preserved, "Test session");
}

#[test]
fn workroom_indexes_exist() {
    // Migration 28 added workroom indexes. Catches a regression where
    // someone drops an ALTER without realizing the migration depends
    // on the prior schema state.
    let conn = fresh_db();
    glasswork_lib::storage::db::run_migrations(&conn).expect("migrations failed");

    let expected_indexes = &[
        "idx_workroom_tasks_project",
        "idx_workroom_tasks_session",
        "idx_workroom_tasks_status",
        "idx_workroom_actions_task",
        "idx_workroom_actions_project",
        "idx_workroom_artifacts_task",
    ];
    for idx in expected_indexes {
        let exists: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='index' AND name=?1",
                [idx],
                |row| row.get(0),
            )
            .unwrap_or(0);
        assert_eq!(exists, 1, "index `{idx}` is missing");
    }
}

#[test]
fn legacy_resource_policies_migrate_to_neutral_table() {
    let conn = fresh_db();
    conn.execute_batch(
        r#"
        CREATE TABLE migrations (
            id INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            applied_at INTEGER NOT NULL DEFAULT (strftime('%s', 'now'))
        );
        -- Migration 7's shape: every install has it, and migration 76
        -- moves stored pdf_edit policies within it.
        CREATE TABLE trust_policies (
            tool_name TEXT PRIMARY KEY,
            policy TEXT NOT NULL DEFAULT 'ask_once',
            updated_at INTEGER NOT NULL
        );
        CREATE TABLE projects (
            id TEXT PRIMARY KEY,
            project_type TEXT NOT NULL DEFAULT 'workroom'
        );
        CREATE TABLE cody_resource_policies (
            id TEXT PRIMARY KEY,
            kind TEXT NOT NULL,
            effect TEXT NOT NULL,
            pattern TEXT NOT NULL,
            created_at TEXT NOT NULL,
            UNIQUE(kind, effect, pattern)
        );
        -- Referenced by migration 60 (no-op without a trusted-only row).
        -- Old-named on purpose: this fixture predates migration 65's rename.
        CREATE TABLE settings (key TEXT PRIMARY KEY, value_json TEXT NOT NULL);
        CREATE TABLE knowledge_source_policies (
            project_id TEXT PRIMARY KEY,
            web_access TEXT NOT NULL,
            connector_access TEXT NOT NULL,
            allow_local_files INTEGER NOT NULL,
            allow_pasted_text INTEGER NOT NULL,
            allow_web_search INTEGER NOT NULL,
            allowed_domains_json TEXT NOT NULL,
            blocked_domains_json TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            selected_source_ids_json TEXT NOT NULL DEFAULT '[]'
        );
        -- Migration 1 created `sessions`, and migration 75 adds a column to
        -- it, so a snapshot stamped past 1 must carry the table. Migration
        -- 53 rewrites the `surface` column migration 45 added.
        CREATE TABLE sessions (
            id TEXT PRIMARY KEY,
            surface TEXT NOT NULL DEFAULT '"workroom"'
        );
        -- Migration 15 created `file_changes`; migration 73 rebuilds it to
        -- drop its sessions foreign key. A snapshot that stamps migration 15
        -- as applied must carry the table, or 73 has nothing to rebuild.
        -- This fixture's copy carries no foreign key, so the key that
        -- migration 73 removes is exercised by
        -- `session_surface_backfill_migrates_terminal_and_gr_rows` instead.
        CREATE TABLE file_changes (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            session_id TEXT NOT NULL,
            file_path TEXT NOT NULL,
            change_type TEXT NOT NULL,
            additions INTEGER NOT NULL DEFAULT 0,
            deletions INTEGER NOT NULL DEFAULT 0,
            diff_text TEXT,
            recorded_at INTEGER NOT NULL
        );
    "#,
    )
    .expect("failed to create legacy resource policy table");

    {
        let tx = conn
            .unchecked_transaction()
            .expect("failed to start transaction");
        for id in 1..47 {
            tx.execute(
                "INSERT INTO migrations (id, name) VALUES (?1, ?2)",
                rusqlite::params![id, format!("migration_{id}")],
            )
            .expect("failed to seed migrations table");
        }
        tx.execute(
            "INSERT INTO cody_resource_policies
             (id, kind, effect, pattern, created_at)
             VALUES ('policy-1', 'path', 'allow', '/tmp/project/**', '2026-01-01T00:00:00Z')",
            [],
        )
        .expect("failed to seed legacy policy");
        tx.commit().expect("failed to commit seeded policy");
    }

    seed_foreign_key_children(&conn, PRE_LEDGER_CHILDREN);
    glasswork_lib::storage::db::run_migrations(&conn).expect("migration 47 failed");

    let copied: String = conn
        .query_row(
            "SELECT pattern FROM resource_policies WHERE id = 'policy-1'",
            [],
            |row| row.get(0),
        )
        .expect("legacy policy was not copied");
    assert_eq!(copied, "/tmp/project/**");

    let legacy_exists: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='cody_resource_policies'",
            [],
            |row| row.get(0),
        )
        .unwrap_or(0);
    assert_eq!(legacy_exists, 0, "legacy table should be removed");
}

/// Minimal pre-migration-60 schema: only the tables migration 60 reads
/// or writes. Migrations 1-59 are marked applied so `run_migrations`
/// applies exactly migration 60.
fn seed_pre_60_db(conn: &Connection, trusted_only: &str) {
    conn.execute_batch(
        r#"
        CREATE TABLE migrations (
            id INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            applied_at INTEGER NOT NULL DEFAULT (strftime('%s', 'now'))
        );
        -- Migration 7's shape: every install has it, and migration 76
        -- moves stored pdf_edit policies within it.
        CREATE TABLE trust_policies (
            tool_name TEXT PRIMARY KEY,
            policy TEXT NOT NULL DEFAULT 'ask_once',
            updated_at INTEGER NOT NULL
        );
        CREATE TABLE projects (
            id TEXT PRIMARY KEY,
            project_type TEXT NOT NULL DEFAULT 'workroom'
        );
        CREATE TABLE settings (
            key TEXT PRIMARY KEY,
            value_json TEXT NOT NULL
        );
        CREATE TABLE knowledge_source_policies (
            project_id TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
            web_access TEXT NOT NULL,
            connector_access TEXT NOT NULL,
            allow_local_files INTEGER NOT NULL,
            allow_pasted_text INTEGER NOT NULL,
            allow_web_search INTEGER NOT NULL,
            allowed_domains_json TEXT NOT NULL,
            blocked_domains_json TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            selected_source_ids_json TEXT NOT NULL DEFAULT '[]'
        );
        -- Pre-migration-62 shape, so metadata migrations after 60 can run
        -- against this fixture too.
        CREATE TABLE knowledge_source_metadata (
            source_id TEXT PRIMARY KEY,
            project_id TEXT NOT NULL,
            content_hash TEXT NOT NULL,
            locator_canonical TEXT NOT NULL,
            provider TEXT,
            external_item_id TEXT,
            mime_type TEXT,
            byte_size INTEGER,
            modified_at TEXT,
            imported_at TEXT NOT NULL,
            extraction_backend TEXT NOT NULL,
            extraction_quality_json TEXT NOT NULL,
            source_policy_snapshot_json TEXT NOT NULL,
            static_snapshot INTEGER NOT NULL DEFAULT 0
        );
        -- Migration 1 created `sessions`, and migration 75 adds a column to
        -- it, so a snapshot stamped past 1 must carry the table. Its key is
        -- all later migrations need here.
        CREATE TABLE sessions (id TEXT PRIMARY KEY);
        -- Migration 15 created `file_changes`; migration 73 rebuilds it to
        -- drop its sessions foreign key. A snapshot that stamps migration 15
        -- as applied must carry the table, or 73 has nothing to rebuild.
        -- This fixture's copy carries no foreign key, so the key that
        -- migration 73 removes is exercised by
        -- `session_surface_backfill_migrates_terminal_and_gr_rows` instead.
        CREATE TABLE file_changes (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            session_id TEXT NOT NULL,
            file_path TEXT NOT NULL,
            change_type TEXT NOT NULL,
            additions INTEGER NOT NULL DEFAULT 0,
            deletions INTEGER NOT NULL DEFAULT 0,
            diff_text TEXT,
            recorded_at INTEGER NOT NULL
        );
    "#,
    )
    .expect("failed to create pre-migration-60 schema");

    {
        let tx = conn
            .unchecked_transaction()
            .expect("failed to start transaction");
        for id in 1..60 {
            tx.execute(
                "INSERT INTO migrations (id, name) VALUES (?1, ?2)",
                rusqlite::params![id, format!("migration_{id}")],
            )
            .expect("failed to seed migrations table");
        }
        tx.commit().expect("failed to commit seeded migrations");
    }

    conn.execute(
        "INSERT INTO settings (key, value_json) VALUES ('workroom.trusted_only', ?1)",
        [trusted_only],
    )
    .expect("failed to seed trusted-only setting");
    for project in ["open-project", "scoped-project", "fresh-project"] {
        conn.execute("INSERT INTO projects (id) VALUES (?1)", [project])
            .expect("failed to seed project");
    }
    conn.execute(
        "INSERT INTO knowledge_source_policies
         (project_id, web_access, connector_access, allow_local_files, allow_pasted_text,
          allow_web_search, allowed_domains_json, blocked_domains_json, updated_at)
         VALUES ('open-project', 'any_domain', 'connected', 1, 1, 1,
                 '[\"example.com\"]', '[\"blocked.test\"]', '2026-01-01T00:00:00Z')",
        [],
    )
    .expect("failed to seed any_domain policy");
    conn.execute(
        "INSERT INTO knowledge_source_policies
         (project_id, web_access, connector_access, allow_local_files, allow_pasted_text,
          allow_web_search, allowed_domains_json, blocked_domains_json, updated_at)
         VALUES ('scoped-project', 'approved_domains', 'connected', 1, 1, 1,
                 '[\"bls.gov\"]', '[]', '2026-01-01T00:00:00Z')",
        [],
    )
    .expect("failed to seed approved_domains policy");
    // "fresh-project" intentionally has no policy row.
}

fn web_policy_row(conn: &Connection, project_id: &str) -> Option<(String, String, i64)> {
    conn.query_row(
        "SELECT web_access, allowed_domains_json, allow_web_search
         FROM gr_source_policies WHERE project_id = ?1",
        [project_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
    .ok()
}

#[test]
fn trusted_only_toggle_stamps_project_web_policies() {
    let conn = fresh_db();
    seed_pre_60_db(&conn, "true");

    seed_foreign_key_children(&conn, PRE_LEDGER_CHILDREN);
    glasswork_lib::storage::db::run_migrations(&conn).expect("migration 60 failed");

    // any_domain fails closed to approved_domains; lists survive.
    assert_eq!(
        web_policy_row(&conn, "open-project"),
        Some((
            "approved_domains".to_string(),
            "[\"example.com\"]".to_string(),
            1
        ))
    );
    // Already-scoped policies are untouched.
    assert_eq!(
        web_policy_row(&conn, "scoped-project"),
        Some((
            "approved_domains".to_string(),
            "[\"bls.gov\"]".to_string(),
            1
        ))
    );
    // Projects with no policy row get one whose empty allowlist resolves
    // to the global default trusted domains.
    assert_eq!(
        web_policy_row(&conn, "fresh-project"),
        Some(("approved_domains".to_string(), "[]".to_string(), 0))
    );
}

/// Migration 66: spreadsheet-model import affinity + truncation flag.
/// The columns must land both on a fresh database and on a synthetic
/// pre-migration-60 snapshot (where migration 64's / 66's idempotent
/// CREATE re-asserts the table before the ALTERs).
#[test]
fn spreadsheet_model_source_hash_and_truncated_columns_exist() {
    let column_names = |conn: &Connection| -> Vec<String> {
        conn.prepare("PRAGMA table_info(spreadsheet_models)")
            .expect("pragma prepares")
            .query_map([], |row| row.get::<_, String>(1))
            .expect("pragma queries")
            .collect::<Result<Vec<_>, _>>()
            .expect("pragma rows collect")
    };

    let fresh = fresh_db();
    glasswork_lib::storage::db::run_migrations(&fresh).expect("migrations failed");
    let columns = column_names(&fresh);
    for column in ["source_package_path", "source_hash", "truncated"] {
        assert!(
            columns.iter().any(|name| name == column),
            "fresh db is missing spreadsheet_models.{column}: {columns:?}"
        );
    }

    let snapshot = fresh_db();
    seed_pre_60_db(&snapshot, "false");
    seed_foreign_key_children(&snapshot, PRE_LEDGER_CHILDREN);
    glasswork_lib::storage::db::run_migrations(&snapshot).expect("snapshot migrations failed");
    let columns = column_names(&snapshot);
    for column in ["source_package_path", "source_hash", "truncated"] {
        assert!(
            columns.iter().any(|name| name == column),
            "pre-60 snapshot is missing spreadsheet_models.{column}: {columns:?}"
        );
    }

    // The truncated flag defaults to 0 for pre-existing rows.
    fresh
        .execute(
            "INSERT INTO spreadsheet_models (id, title, format, duckdb_path, created_at, updated_at)
             VALUES ('m1', 'Legacy', 'xlsx', '/tmp/m1.duckdb', '2026-01-01', '2026-01-01')",
            [],
        )
        .expect("insert without new columns still works");
    let truncated: i64 = fresh
        .query_row(
            "SELECT truncated FROM spreadsheet_models WHERE id = 'm1'",
            [],
            |row| row.get(0),
        )
        .expect("truncated readable");
    assert_eq!(truncated, 0);
}

#[test]
fn trusted_only_off_leaves_project_web_policies_alone() {
    let conn = fresh_db();
    seed_pre_60_db(&conn, "false");

    seed_foreign_key_children(&conn, PRE_LEDGER_CHILDREN);
    glasswork_lib::storage::db::run_migrations(&conn).expect("migration 60 failed");

    assert_eq!(
        web_policy_row(&conn, "open-project"),
        Some(("any_domain".to_string(), "[\"example.com\"]".to_string(), 1))
    );
    assert_eq!(web_policy_row(&conn, "fresh-project"), None);
}

#[test]
fn session_surface_backfill_migrates_terminal_and_gr_rows() {
    let conn = fresh_db();
    conn.execute_batch(
        r#"
        CREATE TABLE migrations (
            id INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            applied_at INTEGER NOT NULL DEFAULT (strftime('%s', 'now'))
        );
        -- Migration 7's shape: every install has it, and migration 76
        -- moves stored pdf_edit policies within it.
        CREATE TABLE trust_policies (
            tool_name TEXT PRIMARY KEY,
            policy TEXT NOT NULL DEFAULT 'ask_once',
            updated_at INTEGER NOT NULL
        );
        CREATE TABLE projects (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            project_type TEXT NOT NULL DEFAULT 'workroom'
        );
        CREATE TABLE sessions (
            id TEXT PRIMARY KEY,
            session_type TEXT NOT NULL,
            project_id TEXT
        );
        CREATE TABLE artifact_versions (
            id TEXT PRIMARY KEY,
            surface TEXT NOT NULL
        );
        CREATE TABLE work_tree_nodes (
            id TEXT PRIMARY KEY,
            scope_key TEXT NOT NULL,
            project_id TEXT,
            session_id TEXT,
            surface TEXT NOT NULL
        );
        CREATE TABLE work_tree_active_leaf (
            scope_key TEXT PRIMARY KEY,
            surface TEXT NOT NULL,
            project_id TEXT,
            session_id TEXT,
            active_node_id TEXT NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE TABLE work_tree_annotations (
            id TEXT PRIMARY KEY,
            node_id TEXT NOT NULL,
            project_id TEXT,
            session_id TEXT,
            surface TEXT NOT NULL
        );
        -- Referenced by migration 60 (no-op without a trusted-only row).
        -- Old-named on purpose: this fixture predates migration 65's rename.
        CREATE TABLE settings (key TEXT PRIMARY KEY, value_json TEXT NOT NULL);
        CREATE TABLE knowledge_source_policies (
            project_id TEXT PRIMARY KEY,
            web_access TEXT NOT NULL,
            connector_access TEXT NOT NULL,
            allow_local_files INTEGER NOT NULL,
            allow_pasted_text INTEGER NOT NULL,
            allow_web_search INTEGER NOT NULL,
            allowed_domains_json TEXT NOT NULL,
            blocked_domains_json TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            selected_source_ids_json TEXT NOT NULL DEFAULT '[]'
        );
        -- Migration 15's exact shape, sessions foreign key included: that
        -- constraint is what migration 73 rebuilds the table to remove.
        CREATE TABLE file_changes (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            session_id TEXT NOT NULL,
            file_path TEXT NOT NULL,
            change_type TEXT NOT NULL,
            additions INTEGER NOT NULL DEFAULT 0,
            deletions INTEGER NOT NULL DEFAULT 0,
            diff_text TEXT,
            recorded_at INTEGER NOT NULL,
            FOREIGN KEY (session_id) REFERENCES sessions(id) ON DELETE CASCADE
        );
    "#,
    )
    .expect("failed to create pre-migration schema");

    {
        let tx = conn
            .unchecked_transaction()
            .expect("failed to start transaction");
        for id in 1..45 {
            tx.execute(
                "INSERT INTO migrations (id, name) VALUES (?1, ?2)",
                rusqlite::params![id, format!("migration_{id}")],
            )
            .expect("failed to seed migrations table");
        }
        tx.commit().expect("failed to commit seeded migrations");
    }

    conn.execute(
        "INSERT INTO projects (id, name, project_type) VALUES (?1, ?2, ?3)",
        rusqlite::params!["knowledge-project", "Notebook", "knowledge"],
    )
    .expect("failed to seed knowledge project");
    conn.execute(
        "INSERT INTO projects (id, name, project_type) VALUES (?1, ?2, ?3)",
        rusqlite::params!["legacy-local-coding-project", "Repo", "cody"],
    )
    .expect("failed to seed legacy local-coding project");

    conn.execute(
        "INSERT INTO sessions (id, session_type, project_id) VALUES (?1, ?2, ?3)",
        rusqlite::params!["terminal-session", "terminal", Option::<String>::None],
    )
    .expect("failed to seed terminal session");
    conn.execute(
        "INSERT INTO sessions (id, session_type, project_id) VALUES (?1, ?2, ?3)",
        rusqlite::params!["knowledge-session", "chat", "knowledge-project"],
    )
    .expect("failed to seed knowledge session");
    conn.execute(
        "INSERT INTO sessions (id, session_type, project_id) VALUES (?1, ?2, ?3)",
        rusqlite::params!["workroom-session", "chat", "legacy-local-coding-project"],
    )
    .expect("failed to seed workroom session");
    conn.execute(
        "INSERT INTO artifact_versions (id, surface) VALUES (?1, ?2)",
        rusqlite::params!["legacy-artifact", "knowledge_lm"],
    )
    .expect("failed to seed artifact version");
    conn.execute(
        "INSERT INTO work_tree_nodes (id, scope_key, project_id, session_id, surface)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        rusqlite::params![
            "legacy-node",
            "knowledge_lm:project:knowledge-project",
            "knowledge-project",
            Option::<String>::None,
            "knowledge_lm"
        ],
    )
    .expect("failed to seed work tree node");
    conn.execute(
        "INSERT INTO work_tree_active_leaf (scope_key, surface, project_id, session_id, active_node_id, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        rusqlite::params![
            "knowledge_lm:project:knowledge-project",
            "knowledge_lm",
            "knowledge-project",
            Option::<String>::None,
            "legacy-node",
            1_i64
        ],
    )
    .expect("failed to seed active leaf");
    conn.execute(
        "INSERT INTO work_tree_annotations (id, node_id, project_id, session_id, surface)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        rusqlite::params![
            "legacy-annotation",
            "legacy-node",
            "knowledge-project",
            Option::<String>::None,
            "knowledge_lm"
        ],
    )
    .expect("failed to seed work tree annotation");

    seed_foreign_key_children(&conn, PRE_LEDGER_CHILDREN);
    glasswork_lib::storage::db::run_migrations(&conn).expect("migration 45 failed");

    let rows = conn
        .prepare("SELECT id, surface FROM sessions ORDER BY id")
        .expect("failed to prepare verification query")
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .expect("failed to query migrated rows")
        .collect::<Result<Vec<_>, _>>()
        .expect("failed to collect migrated rows");

    assert_eq!(
        rows,
        vec![
            ("knowledge-session".to_string(), "\"workroom\"".to_string()),
            ("terminal-session".to_string(), "\"workroom\"".to_string()),
            ("workroom-session".to_string(), "\"workroom\"".to_string()),
        ]
    );

    // Migration 65 moves GR projects from the legacy 'knowledge'
    // project_type to 'gr'.
    let project_type: String = conn
        .query_row(
            "SELECT project_type FROM projects WHERE id = 'knowledge-project'",
            [],
            |row| row.get(0),
        )
        .expect("failed to load migrated project type");
    assert_eq!(project_type, "gr");

    let artifact_surface: String = conn
        .query_row(
            "SELECT surface FROM artifact_versions WHERE id = 'legacy-artifact'",
            [],
            |row| row.get(0),
        )
        .expect("failed to load artifact surface");
    assert_eq!(artifact_surface, "workroom");

    let work_tree_row = conn
        .query_row(
            "SELECT surface, scope_key FROM work_tree_nodes WHERE id = 'legacy-node'",
            [],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .expect("failed to load work tree node");
    assert_eq!(
        work_tree_row,
        (
            "workroom".to_string(),
            "workroom:project:knowledge-project".to_string()
        )
    );

    let active_leaf_row = conn
        .query_row(
            "SELECT surface, scope_key FROM work_tree_active_leaf WHERE active_node_id = 'legacy-node'",
            [],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .expect("failed to load active leaf");
    assert_eq!(
        active_leaf_row,
        (
            "workroom".to_string(),
            "workroom:project:knowledge-project".to_string()
        )
    );

    let annotation_surface: String = conn
        .query_row(
            "SELECT surface FROM work_tree_annotations WHERE id = 'legacy-annotation'",
            [],
            |row| row.get(0),
        )
        .expect("failed to load annotation surface");
    assert_eq!(annotation_surface, "workroom");
}

/// Migration 73 rebuilds `file_changes` to drop its `sessions` foreign
/// key. `file_changes` is keyed by the agent's runtime channel id
/// (`workmate-run:<id>`, `general-chat:<id>`, `routine-run-<uuid>`), and
/// those ids name no session, so the constraint forced every such run to
/// fabricate a `sessions` row before it could record anything.
///
/// The rebuild must carry existing rows across unchanged, and the
/// rebuilt table must accept a channel id that names no session while
/// `PRAGMA foreign_keys` is ON.
#[test]
fn migration_73_drops_the_file_changes_session_foreign_key() {
    let conn = fresh_db();
    conn.execute_batch(
        r#"
        CREATE TABLE migrations (
            id INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            applied_at INTEGER NOT NULL DEFAULT (strftime('%s', 'now'))
        );
        -- Migration 7's shape: every install has it, and migration 76
        -- moves stored pdf_edit policies within it.
        CREATE TABLE trust_policies (
            tool_name TEXT PRIMARY KEY,
            policy TEXT NOT NULL DEFAULT 'ask_once',
            updated_at INTEGER NOT NULL
        );
        CREATE TABLE sessions (id TEXT PRIMARY KEY);
        -- Migration 15's exact shape, foreign key included.
        CREATE TABLE file_changes (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            session_id TEXT NOT NULL,
            file_path TEXT NOT NULL,
            change_type TEXT NOT NULL,
            additions INTEGER NOT NULL DEFAULT 0,
            deletions INTEGER NOT NULL DEFAULT 0,
            diff_text TEXT,
            recorded_at INTEGER NOT NULL,
            FOREIGN KEY (session_id) REFERENCES sessions(id) ON DELETE CASCADE
        );
        -- Migration 63's shape. A real database stamped at 72 has this
        -- table, and migration 74 adds a column to it, so the snapshot
        -- has to carry it or the run fails on a table that would exist
        -- in every install this test claims to model.
        CREATE TABLE routines (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            prompt TEXT NOT NULL,
            project_id TEXT,
            cron_expr TEXT NOT NULL,
            enabled INTEGER NOT NULL DEFAULT 1,
            next_run_at INTEGER,
            last_run_at INTEGER,
            created_at INTEGER NOT NULL
        );
    "#,
    )
    .expect("failed to create pre-migration-73 schema");

    {
        let tx = conn
            .unchecked_transaction()
            .expect("failed to start transaction");
        for id in 1..73 {
            tx.execute(
                "INSERT INTO migrations (id, name) VALUES (?1, ?2)",
                rusqlite::params![id, format!("migration_{id}")],
            )
            .expect("failed to seed migrations table");
        }
        tx.commit().expect("failed to commit seeded migrations");
    }

    conn.execute("INSERT INTO sessions (id) VALUES ('real-session')", [])
        .expect("failed to seed session");
    conn.execute(
        "INSERT INTO file_changes
         (id, session_id, file_path, change_type, additions, deletions, diff_text, recorded_at)
         VALUES (7, 'real-session', 'src/main.rs', 'modified', 3, 1, '@@ diff @@', 1700000000)",
        [],
    )
    .expect("failed to seed file change");

    seed_foreign_key_children(&conn, PRE_LEDGER_CHILDREN);
    seed_foreign_key_children(&conn, LEDGER_CHILDREN);
    glasswork_lib::storage::db::run_migrations(&conn).expect("migration 73 failed");

    // The rebuild copies every column, primary key included.
    let row = conn
        .query_row(
            "SELECT id, session_id, file_path, change_type, additions, deletions,
                    diff_text, recorded_at
             FROM file_changes",
            [],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, i64>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, i64>(7)?,
                ))
            },
        )
        .expect("seeded file change did not survive the rebuild");
    assert_eq!(
        row,
        (
            7,
            "real-session".to_string(),
            "src/main.rs".to_string(),
            "modified".to_string(),
            3,
            1,
            "@@ diff @@".to_string(),
            1_700_000_000
        )
    );

    // The foreign key is gone, and the scratch table it was rebuilt
    // through does not linger.
    let foreign_keys: i64 = conn
        .query_row(
            "SELECT count(*) FROM pragma_foreign_key_list('file_changes')",
            [],
            |row| row.get(0),
        )
        .expect("failed to read foreign key list");
    assert_eq!(foreign_keys, 0, "file_changes still declares a foreign key");

    let leftover: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master
              WHERE type='table' AND name='file_changes_rebuild'",
            [],
            |row| row.get(0),
        )
        .unwrap_or(0);
    assert_eq!(leftover, 0, "the rebuild scratch table was left behind");

    // `run_migrations` leaves foreign keys ON, so this insert is the
    // behavior the migration exists to deliver: a run-scoped channel id
    // that names no session records a change without a fabricated row.
    let enforcing: i64 = conn
        .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
        .expect("failed to read foreign_keys pragma");
    assert_eq!(enforcing, 1, "foreign keys must be enforced for this check");
    conn.execute(
        "INSERT INTO file_changes
         (session_id, file_path, change_type, additions, deletions, recorded_at)
         VALUES ('workmate-run:abc123', 'src/lib.rs', 'created', 10, 0, 1700000001)",
        [],
    )
    .expect("a run-scoped channel id should no longer need a sessions row");

    // The session index survives the rebuild.
    let index_exists: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master
              WHERE type='index' AND name='idx_file_changes_session'",
            [],
            |row| row.get(0),
        )
        .unwrap_or(0);
    assert_eq!(index_exists, 1, "idx_file_changes_session is missing");
}

/// Migration 75: a task's stored model counts only after an explicit pick.
///
/// Every task created before the marker stored the THEN-default model, and
/// nothing read it back, so a legacy row names a model nobody chose. The
/// migration must land every existing row unpinned (they fall back to the
/// current default) without touching the stored provider columns.
#[test]
fn migration_75_leaves_legacy_sessions_unpinned() {
    let conn = fresh_db();
    conn.execute_batch(
        r#"
        CREATE TABLE migrations (
            id INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            applied_at INTEGER NOT NULL DEFAULT (strftime('%s', 'now'))
        );
        -- Migration 7's shape: every install has it, and migration 76
        -- moves stored pdf_edit policies within it.
        CREATE TABLE trust_policies (
            tool_name TEXT PRIMARY KEY,
            policy TEXT NOT NULL DEFAULT 'ask_once',
            updated_at INTEGER NOT NULL
        );
        -- The sessions shape a database stamped at 74 carries.
        CREATE TABLE sessions (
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
            last_activity_at TEXT NOT NULL,
            starred INTEGER NOT NULL DEFAULT 0,
            project_id TEXT,
            sort_order INTEGER NOT NULL DEFAULT 0,
            pinned INTEGER NOT NULL DEFAULT 0,
            surface TEXT NOT NULL DEFAULT 'workroom'
        );
    "#,
    )
    .expect("failed to create pre-migration-75 schema");
    {
        let tx = conn
            .unchecked_transaction()
            .expect("failed to start transaction");
        for id in 1..=74 {
            tx.execute(
                "INSERT INTO migrations (id, name) VALUES (?1, ?2)",
                rusqlite::params![id, format!("migration_{id}")],
            )
            .expect("failed to seed migrations table");
        }
        tx.commit().expect("failed to commit seeded migrations");
    }
    conn.execute(
        "INSERT INTO sessions (id, name, session_type, provider_type, provider_model,
                               status, created_at, last_activity_at)
         VALUES ('legacy-task', 'Old task', '\"chat\"', 'openai', 'gpt-4o',
                 '\"idle\"', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
        [],
    )
    .expect("failed to seed legacy task");

    seed_foreign_key_children(&conn, PRE_LEDGER_CHILDREN);
    seed_foreign_key_children(&conn, LEDGER_CHILDREN);
    glasswork_lib::storage::db::run_migrations(&conn).expect("migration 75 failed");

    let (pinned, follows_app, provider_type, model): (i64, bool, String, String) = conn
        .query_row(
            "SELECT provider_pinned, provider_follows_app, provider_type, provider_model
             FROM sessions WHERE id = 'legacy-task'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .expect("legacy task must carry the explicit-pick marker");
    assert_eq!(pinned, 0, "a legacy task's stored model was never picked");
    assert!(
        !follows_app,
        "migration 78 preserves the legacy task's mode default"
    );
    assert_eq!(
        (provider_type.as_str(), model.as_str()),
        ("openai", "gpt-4o"),
        "the stored provider columns are untouched"
    );
}

/// FK INDEX LOCK: deleting a parent row makes SQLite look up its children by
/// every foreign-key column. A column that no index serves turns each deleted
/// row into a full scan of the child table, so one thread's purge slowed with
/// every other thread's history. The columns come from the live schema, so a
/// foreign key added by any later migration is held to the same rule.
#[test]
fn every_foreign_key_child_lookup_uses_an_index() {
    let conn = fresh_db();
    glasswork_lib::storage::db::run_migrations(&conn).expect("migrations failed");
    let keys: Vec<(String, String)> = conn
        .prepare(
            "SELECT child.name, group_concat(quote(key.\"from\") || ' = ?', ' AND ')
             FROM sqlite_schema AS child, pragma_foreign_key_list(child.name) AS key
             WHERE child.type = 'table'
             GROUP BY child.name, key.id",
        )
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(!keys.is_empty(), "the schema declares foreign keys");

    let mut scans = Vec::new();
    for (table, columns) in keys {
        let lookup = columns.replace('\'', "\"");
        let plan: String = conn
            .query_row(
                &format!("EXPLAIN QUERY PLAN SELECT 1 FROM \"{table}\" WHERE {lookup}"),
                rusqlite::params_from_iter(lookup.matches('?').map(|_| "id")),
                |row| row.get(3),
            )
            .unwrap();
        if !plan.starts_with("SEARCH") {
            scans.push(format!("{table}: {lookup}"));
        }
    }
    assert!(
        scans.is_empty(),
        "add an index that starts with each of these foreign-key columns:\n{}",
        scans.join("\n")
    );
}
