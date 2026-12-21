//! Per-session agent todo lists (Commit 6 of the SDK-ideas push).
//!
//! Stored as a single JSON-blob row keyed by `session_id`. The agent
//! invokes the `todo_write` tool with the full updated list each time
//! (idempotent), so we replace the row rather than append. The full
//! original list is reconstructible from the trace if needed; this
//! table is the live "what's the agent doing right now?" view that
//! the UI reads to show progress.

use serde::{Deserialize, Serialize};

use super::db;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TodoItem {
    /// Imperative form: "Run tests".
    pub content: String,
    /// Present-continuous form rendered while in_progress: "Running tests".
    #[serde(default)]
    pub active_form: Option<String>,
    /// pending | in_progress | completed
    pub status: String,
}

pub fn save_todos(
    session_id: &str,
    todos: &[TodoItem],
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let json = serde_json::to_string(todos)?;
    let now = chrono::Utc::now().timestamp();
    db::with_db(|conn| {
        conn.execute(
            "INSERT INTO agent_todos (session_id, todos_json, updated_at) \
             VALUES (?1, ?2, ?3) \
             ON CONFLICT(session_id) DO UPDATE SET \
                todos_json = excluded.todos_json, \
                updated_at = excluded.updated_at",
            rusqlite::params![session_id, json, now],
        )?;
        Ok(())
    })
}
