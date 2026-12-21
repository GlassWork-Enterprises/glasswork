use crate::storage::work_tree::{load_tree, WorkTreeScope, WorkTreeView};

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkTreeScopeRequest {
    pub surface: String,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
}

#[tauri::command]
pub async fn work_tree_load(request: WorkTreeScopeRequest) -> Result<WorkTreeView, String> {
    load_tree(scope_from_request(request)).map_err(|error| error.to_string())
}

fn scope_from_request(request: WorkTreeScopeRequest) -> WorkTreeScope {
    WorkTreeScope {
        surface: request.surface,
        project_id: request.project_id,
        session_id: request.session_id,
    }
}
