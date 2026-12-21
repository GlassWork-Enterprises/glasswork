use crate::storage::trusted_sources::{self, TrustedSource};

#[tauri::command]
pub async fn trusted_sources_list() -> Result<Vec<TrustedSource>, String> {
    trusted_sources::list().map_err(|e| format!("Failed to list trusted sources: {e}"))
}

#[tauri::command]
pub async fn trusted_sources_add(
    domain: String,
    label: Option<String>,
) -> Result<TrustedSource, String> {
    trusted_sources::add(&domain, label.as_deref())
        .map_err(|e| format!("Failed to add trusted source: {e}"))
}

#[tauri::command]
pub async fn trusted_sources_remove(id: String) -> Result<(), String> {
    let n = trusted_sources::remove(&id)
        .map_err(|e| format!("Failed to remove trusted source: {e}"))?;
    if n == 0 {
        return Err("Source not found.".to_string());
    }
    Ok(())
}

#[tauri::command]
pub async fn trusted_sources_get_mode() -> Result<bool, String> {
    trusted_sources::get_trusted_only()
        .map_err(|e| format!("Failed to read trusted-only mode: {e}"))
}

#[tauri::command]
pub async fn trusted_sources_set_mode(trusted_only: bool) -> Result<(), String> {
    trusted_sources::set_trusted_only(trusted_only)
        .map_err(|e| format!("Failed to set trusted-only mode: {e}"))
}
