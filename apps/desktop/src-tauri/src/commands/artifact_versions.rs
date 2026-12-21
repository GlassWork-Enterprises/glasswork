use crate::storage::artifact_versions::{
    list_versions, ArtifactVersionFilter, ArtifactVersionRecord,
};

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactVersionListRequest {
    pub project_id: Option<String>,
    pub session_id: Option<String>,
    pub task_id: Option<String>,
    pub path: Option<String>,
    pub limit: Option<usize>,
}

#[tauri::command]
pub async fn artifact_version_list(
    request: ArtifactVersionListRequest,
) -> Result<Vec<ArtifactVersionRecord>, String> {
    list_versions(ArtifactVersionFilter {
        project_id: request.project_id,
        session_id: request.session_id,
        task_id: request.task_id,
        path: request.path,
        limit: request.limit,
    })
    .map_err(|error| error.to_string())
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactVersionLatestForRunsRequest {
    pub run_ids: Vec<String>,
    /// `chips` for transcript chips, `saved` for every file a run saved.
    pub files: crate::storage::artifact_versions::RunFiles,
}

/// The newest version of each file each run saved: one query for a whole
/// transcript page, with the per-run file limit owned by storage.
#[tauri::command]
pub async fn artifact_version_latest_for_runs(
    request: ArtifactVersionLatestForRunsRequest,
) -> Result<Vec<ArtifactVersionRecord>, String> {
    crate::storage::artifact_versions::latest_versions_for_runs(&request.run_ids, request.files)
        .map_err(|error| error.to_string())
}
