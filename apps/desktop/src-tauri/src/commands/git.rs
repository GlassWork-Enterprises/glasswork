use crate::git;

#[tauri::command]
pub async fn git_is_repo(cwd: String) -> Result<bool, String> {
    Ok(git::is_git_repo(&cwd).await)
}

#[tauri::command]
pub async fn git_file_diff(cwd: String, path: String) -> Result<String, String> {
    git::file_diff(&cwd, &path)
        .await
        .map_err(|e| format!("Failed to get file diff: {}", e))
}

#[tauri::command]
pub async fn git_worktree_run_copy_changed_files(
    cwd: String,
    base_head: String,
) -> Result<Vec<git::FileChange>, String> {
    git::changed_files_against(&cwd, &base_head)
        .await
        .map_err(|e| format!("Failed to get run copy changed files: {}", e))
}

#[tauri::command]
pub async fn git_worktree_run_copy_file_diff(
    cwd: String,
    path: String,
    base_head: String,
) -> Result<String, String> {
    git::file_diff_against(&cwd, &path, &base_head)
        .await
        .map_err(|e| format!("Failed to get run copy file diff: {}", e))
}

#[tauri::command]
pub async fn git_worktree_prepare_run_copy(
    cwd: String,
    session_id: Option<String>,
) -> Result<git::GitWorktreeRunCopy, String> {
    git::worktree_prepare_run(&cwd, session_id.as_deref())
        .await
        .map_err(|e| format!("Failed to prepare run copy: {}", e))
}

/// The backend decides whether a run copy holds work; the caller cannot force
/// a removal. A kept copy is an `Ok` outcome, not an error.
#[tauri::command]
pub async fn git_worktree_cleanup_run_copy(
    cwd: String,
    path: String,
    branch: String,
    programs: tauri::State<'_, std::sync::Arc<crate::managed_programs::ProgramManager>>,
) -> Result<git::RunCopyCleanup, String> {
    // A preview outlives its run, so its folder must too.
    if programs.runs_inside(std::path::Path::new(path.trim())) {
        return Ok(git::RunCopyCleanup::KeptRunning);
    }
    git::worktree_cleanup_run(&cwd, &path, &branch)
        .await
        .map_err(|e| format!("Failed to clean up run copy: {}", e))
}
