use crate::storage::project_memory;

#[tauri::command]
pub async fn project_memory_recent_tasks(
    project_id: String,
) -> Result<Vec<serde_json::Value>, String> {
    project_memory::recent_tasks(&project_id)
        .map_err(|e| format!("Failed to read recent tasks: {e}"))
}
