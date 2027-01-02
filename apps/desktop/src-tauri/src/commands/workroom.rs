//! # Workroom commands
//!
//! Workroom runs on the same minimalist SimpleLoop core as Grounded Research.
//! These commands expose the profile-scoped tool manifest from the shared
//! registry and a sandbox-checked text-file read used by the run ledger's
//! document outputs.

use crate::agent::text_read::{read_text_capped, READ_TEXT_CAP_BYTES};
use crate::security::sandbox::{AccessDecision, FileOperation, FileSandbox};
use parking_lot::Mutex;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::Arc;

#[tauri::command]
pub async fn workroom_tools_for_product(product: String) -> Result<Vec<String>, String> {
    // `product` keeps its historical wire name; values are run-profile ids
    // plus the legacy aliases `AgentRunProfile::parse` absorbs.
    let profile = crate::agent::AgentRunProfile::parse(&product)
        .ok_or_else(|| format!("Unknown product: {product}"))?;
    Ok(crate::agent::tool_registry::tool_names_for_profile(profile)
        .into_iter()
        .map(String::from)
        .collect())
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkroomTextFile {
    pub path: String,
    pub content: String,
    pub truncated: bool,
}

/// Resolve a possibly-relative path from an agent answer. Paths in answers
/// are relative to the run's working directory: the project's directories
/// for project runs, or the session's scratch workspace otherwise.
fn resolve_readable_path(
    path: &str,
    project_id: Option<&str>,
    session_id: Option<&str>,
) -> PathBuf {
    let raw = PathBuf::from(path);
    if raw.is_absolute() || raw.exists() {
        return raw;
    }
    let mut roots = Vec::new();
    if let Some(project_id) = project_id {
        if let Ok(projects) = crate::storage::projects::list_projects() {
            if let Some(project) = projects.into_iter().find(|p| p.id == project_id) {
                roots.push(PathBuf::from(project.working_directory));
                roots.extend(
                    project
                        .additional_directories
                        .into_iter()
                        .map(PathBuf::from),
                );
            }
        }
    }
    if let Some(session_id) = session_id {
        if let Some(workspace) = crate::commands::simple_loop::session_workspace_path(session_id) {
            roots.push(workspace);
        }
    }
    for root in roots {
        let candidate = root.join(path);
        if candidate.exists() {
            return candidate;
        }
    }
    raw
}

const FULL_TEXT_EXTENSIONS: &[&str] = &["md", "markdown", "txt"];

/// Read authored files in full. Bound the read to the size observed on disk
/// so a growing file or a special device cannot produce an endless response.
async fn read_viewer_text(path: &std::path::Path) -> Result<(String, bool), String> {
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default();
    if !FULL_TEXT_EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str()) {
        return read_text_capped(path, READ_TEXT_CAP_BYTES).await;
    }
    let metadata = tokio::fs::metadata(path)
        .await
        .map_err(|err| err.to_string())?;
    if !metadata.is_file() {
        return Err("Expected a regular text file.".into());
    }
    let size = usize::try_from(metadata.len()).map_err(|_| "File is too large to display.")?;
    let (text, truncated) = read_text_capped(path, size).await?;
    if truncated {
        return Err("File changed while opening. Please reopen it.".into());
    }
    Ok((text, false))
}

/// Read a sandbox-checked UTF-8 file for the Workroom document viewer.
#[tauri::command]
pub async fn workroom_read_text_file(
    path: String,
    project_id: Option<String>,
    session_id: Option<String>,
    sandbox: tauri::State<'_, Arc<Mutex<FileSandbox>>>,
) -> Result<WorkroomTextFile, String> {
    let resolved = resolve_readable_path(&path, project_id.as_deref(), session_id.as_deref());
    // The user opened this file in the viewer, which is the consent an
    // agent read outside its roots asks for, so only the blocklist refuses.
    let decision = sandbox.lock().check_path(&resolved, FileOperation::Read);
    if decision == AccessDecision::Denied {
        return Err(format!(
            "reading '{}' is blocked by security policy",
            resolved.display()
        ));
    }
    let (content, truncated) = read_viewer_text(&resolved).await?;
    Ok(WorkroomTextFile {
        path: resolved.to_string_lossy().into_owned(),
        content,
        truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::resolve_readable_path;
    use std::path::PathBuf;

    #[test]
    fn full_text_extensions_match_the_output_panel() {
        let routing = include_str!("../../../src/lib/workroom/outputClassification.ts");
        let extensions: Vec<_> = routing
            .split_once("const FULL_TEXT_EXTENSIONS = new Set([")
            .unwrap()
            .1
            .split_once(']')
            .unwrap()
            .0
            .split('\'')
            .skip(1)
            .step_by(2)
            .collect();
        assert_eq!(extensions, super::FULL_TEXT_EXTENSIONS);
    }

    #[tokio::test]
    async fn full_documents_keep_the_tail_past_the_source_preview_limit() {
        let dir = tempfile::tempdir().unwrap();
        let body = "x".repeat(super::READ_TEXT_CAP_BYTES) + "🌍 End";
        for ext in ["md", "markdown", "TXT", "html"] {
            let path = dir.path().join(format!("report.{ext}"));
            std::fs::write(&path, &body).unwrap();
            let (text, truncated) = super::read_viewer_text(&path).await.unwrap();
            assert_eq!(truncated, ext == "html");
            if !truncated {
                assert_eq!(text, body);
            }
        }
    }

    #[test]
    fn absolute_paths_pass_through_unresolved() {
        assert_eq!(
            resolve_readable_path("/tmp/notes.md", Some("p1"), None),
            PathBuf::from("/tmp/notes.md")
        );
    }

    #[test]
    fn relative_paths_without_context_pass_through() {
        assert_eq!(
            resolve_readable_path("outputs/missing.md", None, None),
            PathBuf::from("outputs/missing.md")
        );
    }

    #[test]
    fn relative_paths_resolve_against_the_session_workspace() {
        let session_id = "ws-resolve-test";
        let workspace = crate::commands::simple_loop::session_workspace_path(session_id)
            .expect("workspace path");
        std::fs::create_dir_all(&workspace).expect("create workspace");
        let file = workspace.join("notes.md");
        std::fs::write(&file, "hello").expect("write file");

        assert_eq!(
            resolve_readable_path("notes.md", None, Some(session_id)),
            file
        );

        std::fs::remove_dir_all(&workspace).ok();
    }
}
