pub mod agent_session_history;
pub mod agent_todos;
pub mod artifact_versions;
pub mod attachment_blobs;
pub mod context_ledger;
pub mod db;
pub(crate) mod file_backups;
pub mod file_changes;
pub mod gr;
mod gr_artifacts;
mod gr_chunking;
mod gr_citations;
#[cfg(test)]
pub(crate) mod gr_eval;
mod gr_evidence;
pub(crate) mod gr_files;
mod gr_fts;
pub mod gr_ingestion_jobs;
pub(crate) mod gr_local_embed;
mod gr_metadata;
pub(crate) mod gr_packing;
mod gr_policy;
pub(crate) mod gr_text;
mod gr_types;
pub mod keychain;
pub mod mcp_servers;
pub mod migrations;
pub mod project_memory;
pub mod projects;
pub mod retention;
pub mod routines;
pub mod run_results;
pub mod sessions;
pub mod settings;
pub mod spreadsheet_grid;
pub mod spreadsheet_inspect;
pub mod spreadsheet_model;
pub mod tool_result_handles;
pub mod trust;
pub mod trust_store;
pub mod trusted_seed;
pub mod trusted_sources;
pub mod work_tree;
pub mod workbench;
pub(crate) mod workbook_staging;

use tauri::AppHandle;

pub async fn init(app: &AppHandle) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    db::init(app).await?;
    // Legacy Twilio credential cleanup. Each delete is a blocking OS
    // keychain round-trip. Nothing at
    // boot depends on it, so it must stay off the setup path (setup
    // block_on's this init before the window shows).
    tauri::async_runtime::spawn_blocking(|| {
        for key in [
            "twilio_account_sid",
            "twilio_auth_token",
            "twilio_from_number",
            "twilio_whatsapp_from_number",
            "twilio_webhook_secret",
            "twilio_webhook_port",
        ] {
            let _ = keychain::delete_api_key(key);
        }
    });
    // Retention sweep for run-history tables (traces, context ledger,
    // trust audit, artifact versions, legacy transcripts). Once per
    // launch, off the setup path so it never delays the window.
    tauri::async_runtime::spawn_blocking(|| {
        if let Err(e) = retention::sweep_run_history() {
            tracing::warn!("Run-history retention sweep failed: {e}");
        }
    });
    if let Err(e) = trusted_sources::seed_defaults_if_needed() {
        tracing::warn!("Failed to seed default trusted sources: {e}");
    }
    tracing::info!("Storage initialized");
    Ok(())
}

#[cfg(test)]
mod architecture_tests {
    use crate::production_source;

    /// Parents a production `INSERT OR REPLACE` may target, each with the
    /// reason its replace cannot fire a cascade that loses data. An entry is
    /// a claim someone must defend.
    const REPLACES_WITH_NO_CHILD_TO_LOSE: [&str; 1] = [
        // `replace_chunk_rows_conn` deletes the source's chunks first, so a
        // replace can only meet a duplicate id, and that row's child is a
        // vector of the text being replaced: it must go with it.
        "gr_chunks",
    ];

    fn rust_sources(directory: &std::path::Path, sources: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(directory).expect("read storage source directory") {
            let path = entry.expect("read storage source entry").path();
            if path.is_dir() {
                rust_sources(&path, sources);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                sources.push(path);
            }
        }
    }

    /// The whole schema's `ON DELETE CASCADE` / `SET NULL` behaviour rests on
    /// `PRAGMA foreign_keys` being ON — but NOT for the reason
    /// `db::configure_connection` claims. `rusqlite` is built with the
    /// `bundled` feature, and `libsqlite3-sys`'s build script compiles the
    /// amalgamation with `-DSQLITE_DEFAULT_FOREIGN_KEYS=1`, so every
    /// connection in this process has them on before anyone runs a pragma —
    /// including the test connections that never call `configure_connection`.
    ///
    /// That is load-bearing in both directions. It is why tests agree with
    /// production about cascades, and it is why the `INSERT OR REPLACE` hazard
    /// below is armed on every connection. If a dependency bump ever drops the
    /// flag, `configure_connection` becomes the only thing turning them on,
    /// unconfigured connections silently stop cascading, and nothing else in
    /// the suite would notice. This test is that notice.
    #[test]
    fn foreign_keys_are_on_before_any_connection_is_configured() {
        let conn = rusqlite::Connection::open_in_memory().expect("in-memory sqlite");
        let enabled: i64 = conn
            .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
            .expect("read the pragma");
        assert_eq!(
            enabled, 1,
            "foreign keys are OFF on a fresh connection. The bundled SQLite build flag \
             (-DSQLITE_DEFAULT_FOREIGN_KEYS=1) is gone, so every connection that skips \
             db::configure_connection has silently stopped enforcing ON DELETE CASCADE."
        );
    }

    /// `INSERT OR REPLACE` is delete-then-insert. Under `PRAGMA foreign_keys =
    /// ON`, replacing a row in a table that OTHER tables reference fires those
    /// tables' delete cascades — so an ordinary "save this project" wipes its
    /// children. That is not hypothetical here: it is how `gr_sources` was
    /// lost on every project update.
    ///
    /// Both halves of this check are derived, not listed: the parent tables
    /// come from the schema's own `REFERENCES` clauses, and the offenders come
    /// from the SQL as written. `spreadsheet_model` is excluded because its
    /// statements target DuckDB, which has no foreign keys.
    #[test]
    fn no_sqlite_upsert_replaces_a_foreign_key_parent() {
        let storage_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/storage");

        // Every table something references is a cascade parent. Asked of a
        // migrated database, not parsed from migration text: a renamed table
        // keeps its old name in the SQL that first created it.
        let conn = rusqlite::Connection::open_in_memory().expect("in-memory sqlite");
        super::db::run_migrations(&conn).expect("migrate");
        let tables: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
            .and_then(|mut statement| {
                statement
                    .query_map([], |row| row.get(0))?
                    .collect::<Result<_, _>>()
            })
            .expect("list tables");
        let mut parents: std::collections::HashSet<String> = std::collections::HashSet::new();
        for table in &tables {
            let referenced: Vec<String> = conn
                .prepare(&format!("PRAGMA foreign_key_list('{table}')"))
                .and_then(|mut statement| {
                    statement
                        .query_map([], |row| row.get(2))?
                        .collect::<Result<_, _>>()
                })
                .expect("read foreign keys");
            parents.extend(referenced);
        }
        assert!(
            parents.len() > 5,
            "found only {parents:?} as foreign-key parents; the schema's shape changed"
        );

        let mut sources = Vec::new();
        rust_sources(&storage_dir, &mut sources);
        let mut offenders: Vec<String> = Vec::new();
        for path in sources {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            // DuckDB projection: no foreign keys, so REPLACE is safe there and
            // the module documents why it uses it.
            if name.starts_with("spreadsheet_") {
                continue;
            }
            let Ok(source) = std::fs::read_to_string(&path) else {
                continue;
            };
            // Production code only. A test helper seeding a fresh row with
            // REPLACE is harmless, and counting it would train the next reader
            // to ignore this test. Every `#[cfg(test)]` item is removed; the
            // file is read to its end.
            let source = production_source::production_source(&source, name);
            for marker in ["INSERT OR REPLACE INTO ", "REPLACE INTO "] {
                for (index, _) in source.match_indices(marker) {
                    // Skip prose: a comment explaining the hazard is not the hazard.
                    let line_start = source[..index].rfind('\n').map(|at| at + 1).unwrap_or(0);
                    if source[line_start..index].trim_start().starts_with("//") {
                        continue;
                    }
                    let rest = &source[index + marker.len()..];
                    let table: String = rest
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                        .collect();
                    if parents.contains(&table)
                        && !REPLACES_WITH_NO_CHILD_TO_LOSE.contains(&table.as_str())
                    {
                        offenders.push(format!("{name} replaces `{table}`"));
                    }
                }
            }
        }
        offenders.sort();
        offenders.dedup();

        assert!(
            offenders.is_empty(),
            "INSERT OR REPLACE on a foreign-key parent deletes the old row first, firing every \
             child table's ON DELETE CASCADE. Write a real upsert (ON CONFLICT ... DO UPDATE) \
             instead: {}",
            offenders.join(", ")
        );
    }

    #[test]
    fn storage_modules_do_not_depend_on_ipc_commands() {
        let storage_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/storage");
        let forbidden = ["crate", "::", "commands"].concat();
        let mut sources = Vec::new();
        rust_sources(&storage_dir, &mut sources);
        let mut offenders = sources
            .into_iter()
            .filter(|path| {
                std::fs::read_to_string(path).is_ok_and(|source| source.contains(&forbidden))
            })
            .filter_map(|path| {
                path.strip_prefix(&storage_dir)
                    .ok()
                    .map(|path| path.display().to_string())
            })
            .collect::<Vec<_>>();
        offenders.sort();

        assert!(
            offenders.is_empty(),
            "storage must own or import domain types, not IPC command types: {}",
            offenders.join(", ")
        );
    }
}

pub(crate) mod spreadsheet_access;
