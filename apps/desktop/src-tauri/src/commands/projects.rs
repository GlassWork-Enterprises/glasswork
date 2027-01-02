use crate::storage::projects::{self, Project};
use chrono::{DateTime, Utc};
use serde::Serialize;
use std::collections::HashSet;
use std::path::PathBuf;
use uuid::Uuid;

const PROJECT_FILE_DISCOVERY_LIMIT: usize = 250;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectFileDiscovery {
    pub path: String,
    pub title: String,
    pub format: String,
    pub source_type: String,
    pub byte_size: Option<u64>,
    pub modified_at: Option<String>,
}

fn discover_project_files_in_roots(
    roots: Vec<PathBuf>,
) -> Result<Vec<ProjectFileDiscovery>, String> {
    let mut seen = HashSet::new();
    let mut discoveries = Vec::new();
    for root in roots {
        if discoveries.len() >= PROJECT_FILE_DISCOVERY_LIMIT {
            break;
        }
        let files = match crate::document_extract::collect_project_document_files(
            &root,
            PROJECT_FILE_DISCOVERY_LIMIT,
        ) {
            Ok(files) => files,
            Err(error) => {
                tracing::warn!(path = %root.display(), "could not discover project files: {error}");
                continue;
            }
        };
        for path in files {
            if discoveries.len() >= PROJECT_FILE_DISCOVERY_LIMIT {
                break;
            }
            let Some(format) = path
                .extension()
                .and_then(|value| value.to_str())
                .map(|value| value.to_ascii_lowercase())
            else {
                continue;
            };
            let canonical = path.canonicalize().unwrap_or_else(|_| path.clone());
            if !seen.insert(canonical.clone()) {
                continue;
            }
            let metadata = std::fs::metadata(&canonical).ok();
            let path_text = canonical.to_string_lossy().into_owned();
            discoveries.push(ProjectFileDiscovery {
                title: canonical
                    .file_name()
                    .and_then(|value| value.to_str())
                    .unwrap_or("Project file")
                    .to_string(),
                source_type: crate::document_extract::infer_source_type(&path_text).to_string(),
                path: path_text,
                format,
                byte_size: metadata.as_ref().map(std::fs::Metadata::len),
                modified_at: metadata
                    .and_then(|value| value.modified().ok())
                    .map(DateTime::<Utc>::from)
                    .map(|value| value.to_rfc3339()),
            });
        }
    }
    discoveries.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(discoveries)
}

fn expand_working_directory(input: &str) -> Result<String, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }

    let path = if trimmed == "~" {
        dirs::home_dir().ok_or_else(|| "Home directory not available".to_string())?
    } else if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        dirs::home_dir()
            .ok_or_else(|| "Home directory not available".to_string())?
            .join(rest)
    } else {
        PathBuf::from(trimmed)
    };

    Ok(path.to_string_lossy().to_string())
}

#[tauri::command]
pub async fn default_project_root() -> Result<String, String> {
    Ok(ensure_default_project_root()?.to_string_lossy().to_string())
}

/// Shared visible default for user-created project content. Document
/// surfaces reuse this instead of inventing another hidden or platform-
/// specific fallback directory.
pub(crate) fn ensure_default_project_root() -> Result<PathBuf, String> {
    let desktop = dirs::desktop_dir()
        .or_else(|| dirs::home_dir().map(|home| home.join("Desktop")))
        .ok_or_else(|| "Desktop directory not available".to_string())?;
    let root = desktop.join(crate::identity::NAME).join("Projects");
    std::fs::create_dir_all(&root)
        .map_err(|e| format!("Failed to create default project folder: {}", e))?;
    Ok(root)
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScratchpadWorkspace {
    pub project: Project,
    pub workspace_directory: String,
}

/// The date lands in a filesystem path; IPC input is untrusted here.
/// Accept exactly YYYY-MM-DD.
fn is_valid_scratchpad_date(date: &str) -> bool {
    date.len() == 10
        && date.bytes().enumerate().all(|(index, byte)| match index {
            4 | 7 => byte == b'-',
            _ => byte.is_ascii_digit(),
        })
}

/// Visible scratch workspace for no-project composing (product decision,
/// 2026-08-12): a real "Scratchpad" project beside the default Projects
/// root, working in a dated folder per day. This replaces the hidden
/// per-session app-data fallback as the default; that fallback remains for
/// runs whose provisioning failed.
#[tauri::command]
pub async fn ensure_scratchpad_project(date: String) -> Result<ScratchpadWorkspace, String> {
    if !is_valid_scratchpad_date(&date) {
        return Err(format!("Invalid scratchpad date: {date}"));
    }
    let desktop = dirs::desktop_dir()
        .or_else(|| dirs::home_dir().map(|home| home.join("Desktop")))
        .ok_or_else(|| "Desktop directory not available".to_string())?;
    let root = desktop.join(crate::identity::NAME).join("Scratchpad");
    // create_project returns the existing project when the folder is
    // already claimed, so this is idempotent across days and sessions.
    let project = create_project(
        "Scratchpad".to_string(),
        root.to_string_lossy().to_string(),
        None,
    )
    .await?;
    let workspace = root.join(&date);
    std::fs::create_dir_all(&workspace)
        .map_err(|e| format!("Failed to create scratchpad folder: {}", e))?;
    Ok(ScratchpadWorkspace {
        project,
        workspace_directory: workspace.to_string_lossy().to_string(),
    })
}

/// Metadata-only background discovery. It walks the project's known roots
/// and stats supported document files, but never parses, indexes, or imports
/// them. Opening or researching one performs the appropriate lazy operation.
#[tauri::command]
pub async fn project_discover_files(
    project_id: String,
) -> Result<Vec<ProjectFileDiscovery>, String> {
    let project = projects::get_project(&project_id)
        .map_err(|error| format!("Failed to load project: {error}"))?
        .ok_or_else(|| format!("Project {project_id} was not found."))?;
    let mut roots = Vec::new();
    if !project.working_directory.trim().is_empty() {
        roots.push(PathBuf::from(project.working_directory));
    }
    roots.extend(
        project
            .additional_directories
            .into_iter()
            .filter(|path| !path.trim().is_empty())
            .map(PathBuf::from),
    );
    tauri::async_runtime::spawn_blocking(move || discover_project_files_in_roots(roots))
        .await
        .map_err(|error| format!("Project file discovery worker failed: {error}"))?
}

/// Two paths refer to the same directory when they canonicalize identically.
/// Canonicalize handles case-insensitive filesystems for paths that exist
/// (create_project creates the new directory before comparing); the exact
/// string fallback only runs when an existing project's directory is gone,
/// where a case-insensitive guess could wrongly merge distinct paths on
/// case-sensitive filesystems.
fn same_directory(left: &str, right: &str) -> bool {
    let trim = |value: &str| value.trim_end_matches(['/', '\\']).to_string();
    match (std::fs::canonicalize(left), std::fs::canonicalize(right)) {
        (Ok(canonical_left), Ok(canonical_right)) => canonical_left == canonical_right,
        _ => trim(left) == trim(right),
    }
}

/// Create a project rooted at `working_directory` — or, when that folder is
/// already claimed by an existing project, return that project instead of
/// creating a duplicate. One directory maps to at most one project: two
/// projects sharing a folder silently cross their threads, sources, and
/// agent workspaces, which is how "my new project sees another project's
/// files" happens.
#[tauri::command]
pub async fn create_project(
    name: String,
    working_directory: String,
    project_type: Option<String>,
) -> Result<Project, String> {
    let now = Utc::now();
    let ptype = project_type.unwrap_or_else(|| "workroom".to_string());
    let working_directory = expand_working_directory(&working_directory)?;
    if !working_directory.is_empty() {
        std::fs::create_dir_all(&working_directory)
            .map_err(|e| format!("Failed to create project folder: {}", e))?;
        let existing = projects::list_projects()
            .map_err(|e| format!("Failed to check existing projects: {}", e))?
            .into_iter()
            .find(|project| same_directory(&project.working_directory, &working_directory));
        if let Some(existing) = existing {
            tracing::info!(
                "create_project: folder already belongs to project {} ({}); returning it",
                existing.id,
                existing.name
            );
            return Ok(existing);
        }
    }
    let git_remote = if ptype != "gr" && !working_directory.is_empty() {
        crate::git::remote_url(&working_directory).await
    } else {
        None
    };
    let project = Project {
        id: Uuid::new_v4().to_string(),
        name,
        working_directory,
        additional_directories: vec![],
        git_remote_url: git_remote,
        pinned: false,
        sort_order: 0,
        collapsed: false,
        permission_level: "default".to_string(),
        project_type: ptype,
        created_at: now,
        last_activity_at: now,
    };

    projects::save_project(&project).map_err(|e| format!("Failed to create project: {}", e))?;

    tracing::info!("Created project: {} ({})", project.id, project.name);
    Ok(project)
}

#[tauri::command]
pub async fn list_projects() -> Result<Vec<Project>, String> {
    projects::list_projects().map_err(|e| format!("Failed to list projects: {}", e))
}

#[tauri::command]
pub async fn update_project(project: Project) -> Result<Project, String> {
    projects::save_project(&project).map_err(|e| format!("Failed to update project: {}", e))?;
    Ok(project)
}

#[tauri::command]
pub async fn delete_project(project_id: String) -> Result<(), String> {
    projects::delete_project(&project_id)
        .map_err(|e| format!("Failed to delete project: {}", e))?;
    // Remove the app-managed source storage for folder-less projects; the
    // rows pointing at it just cascaded away, so the bytes would otherwise
    // be orphaned in a hidden directory forever. A visible
    // <working_directory>/sources folder is deliberately left alone —
    // deleting a project must not destroy files the user can see.
    crate::storage::gr_files::cleanup_app_managed_storage(&project_id);
    Ok(())
}

#[tauri::command]
pub async fn reorder_projects(orders: Vec<(String, i32)>) -> Result<(), String> {
    projects::update_sort_orders(&orders).map_err(|e| format!("Failed to reorder projects: {}", e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn scratchpad_date_accepts_only_strict_iso_days() {
        assert!(is_valid_scratchpad_date("2026-08-12"));
        assert!(!is_valid_scratchpad_date("2026-8-12"));
        assert!(!is_valid_scratchpad_date("2026-08-12x"));
        assert!(!is_valid_scratchpad_date("../etc/passwd"));
        assert!(!is_valid_scratchpad_date("2026/08/12"));
        assert!(!is_valid_scratchpad_date(""));
    }

    #[test]
    fn project_file_discovery_reads_mixed_metadata_without_importing() {
        let root = tempdir().unwrap();
        let nested = root.path().join("models");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(root.path().join("Forecast.xlsx"), b"xlsx bytes").unwrap();
        std::fs::write(nested.join("Inputs.xlsm"), b"xlsm bytes").unwrap();
        std::fs::write(root.path().join("Brief.docx"), b"docx bytes").unwrap();
        std::fs::write(root.path().join("Agreement.pdf"), b"pdf bytes").unwrap();
        std::fs::write(root.path().join("Pitch.pptx"), b"pptx bytes").unwrap();
        std::fs::write(root.path().join("~$Forecast.xlsx"), b"lock bytes").unwrap();

        let discovered = discover_project_files_in_roots(vec![root.path().to_path_buf()]).unwrap();

        assert_eq!(discovered.len(), 5);
        assert_eq!(
            discovered
                .iter()
                .map(|file| (file.title.clone(), file.source_type.clone()))
                .collect::<Vec<_>>(),
            vec![
                ("Agreement.pdf".to_string(), "pdf".to_string()),
                ("Brief.docx".to_string(), "doc".to_string()),
                ("Forecast.xlsx".to_string(), "sheet".to_string()),
                ("Pitch.pptx".to_string(), "doc".to_string()),
                ("Inputs.xlsm".to_string(), "sheet".to_string()),
            ]
        );
        assert_eq!(
            discovered
                .iter()
                .find(|file| file.title == "Forecast.xlsx")
                .and_then(|file| file.byte_size),
            Some(10)
        );
    }

    #[cfg(unix)]
    #[test]
    fn project_file_discovery_follows_current_link_targets_and_deduplicates_files() {
        use std::os::unix::fs::symlink;
        let project = tempdir().unwrap();
        let target = tempdir().unwrap();
        let pdf = target.path().join("Brief.pdf");
        std::fs::write(&pdf, b"brief").unwrap();
        let link = project.path().join("linked");
        symlink(target.path(), &link).unwrap();
        symlink(&pdf, project.path().join("alias.pdf")).unwrap();
        symlink(target.path(), project.path().join("sources")).unwrap();
        let scan = || discover_project_files_in_roots(vec![project.path().into()]).unwrap();
        let files = scan();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, pdf.canonicalize().unwrap().to_string_lossy());

        let other = tempdir().unwrap();
        std::fs::write(other.path().join("Next.xlsx"), b"sheet").unwrap();
        std::fs::remove_file(&link).unwrap();
        symlink(other.path(), &link).unwrap();
        std::fs::remove_file(project.path().join("alias.pdf")).unwrap();
        let files = scan();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].title, "Next.xlsx");
    }
}
