use tauri::AppHandle;

use crate::gr::ingestion::{self, GrIngestRequest};
use crate::storage::gr::GrSnapshot;

#[tauri::command]
pub async fn gr_get_snapshot(project_id: String) -> Result<GrSnapshot, String> {
    crate::storage::gr::snapshot(&project_id)
        .map_err(|e| format!("Failed to load Grounded Research snapshot: {e}"))
}

#[tauri::command]
pub async fn gr_start_ingestion(
    app: AppHandle,
    request: GrIngestRequest,
) -> Result<String, String> {
    ingestion::start_ingestion(app, request).await
}

#[tauri::command]
pub async fn gr_cancel_ingestion(job_id: String) -> Result<bool, String> {
    ingestion::cancel_ingestion(job_id).await
}

#[tauri::command]
pub async fn gr_list_ingestion_jobs(
    project_id: Option<String>,
) -> Result<Vec<crate::storage::gr_ingestion_jobs::GrIngestionJobRecord>, String> {
    crate::storage::gr_ingestion_jobs::list_recent(project_id.as_deref(), 100)
        .map_err(|e| format!("Failed to load Grounded Research ingestion jobs: {e}"))
}
