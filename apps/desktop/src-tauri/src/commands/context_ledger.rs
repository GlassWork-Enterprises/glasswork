use crate::storage::context_ledger::{self, ContextLedgerEvent};

#[tauri::command]
pub async fn context_ledger_recent_for_project(
    project_id: String,
    limit: Option<i64>,
) -> Result<Vec<ContextLedgerEvent>, String> {
    context_ledger::recent_for_project(&project_id, limit.unwrap_or(8).max(1))
        .map_err(|e| format!("Failed to load project context ledger events: {e}"))
}

#[tauri::command]
pub async fn context_ledger_recent_for_session(
    session_id: String,
    limit: Option<i64>,
) -> Result<Vec<ContextLedgerEvent>, String> {
    context_ledger::recent_for_session(&session_id, limit.unwrap_or(6).max(1))
        .map_err(|e| format!("Failed to load session context ledger events: {e}"))
}
