use chrono::{DateTime, Utc};
use serde::Serialize;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::document_extract::{collect_project_document_files, infer_source_type};
use crate::gr::source_policy::validate_source_policy;
use crate::storage::gr::{self, GrSource};

const PROJECT_DOCUMENT_LIMIT: usize = 250;

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectDocumentSyncReport {
    pub discovered: usize,
    pub indexed: usize,
    pub unchanged: usize,
    pub failed: usize,
    pub errors: Vec<String>,
}

pub(crate) async fn index_local_document(
    project_id: &str,
    path: &Path,
) -> Result<(GrSource, bool), String> {
    let path_text = path.to_string_lossy().into_owned();
    let parsed = crate::document_extract::parse_local_document(&path_text).await?;
    let title = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("Local source");
    let source_type = infer_source_type(&path_text);
    let mut source = gr::create_source(project_id, source_type, title, &path_text, &parsed.text);
    if let Some(metadata) = source.metadata.as_mut() {
        let file_metadata = std::fs::metadata(path).ok();
        metadata.byte_size = file_metadata.as_ref().map(|value| value.len() as i64);
        metadata.modified_at = file_metadata
            .and_then(|value| value.modified().ok())
            .map(DateTime::<Utc>::from)
            .map(|value| value.to_rfc3339());
        metadata.extraction_backend = parsed.telemetry.backend.clone();
        metadata.extraction_quality = parsed.extraction_quality();
    }
    let plan = gr::prepare_source_upsert(source)
        .map_err(|error| format!("Failed to prepare source update: {error}"))?;
    let changed = gr::commit_parsed_source(&plan, &parsed)
        .map_err(|error| format!("Failed to commit indexed source: {error}"))?;
    Ok((plan.source, changed))
}

pub(crate) async fn sync_project_documents(
    project_id: &str,
) -> Result<ProjectDocumentSyncReport, String> {
    validate_source_policy(project_id, "file", None)?;
    let project = crate::storage::projects::get_project(project_id)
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

    let existing = gr::list_sources(project_id)
        .map_err(|error| format!("Failed to load Grounded Research sources: {error}"))?;
    let mut seen = HashSet::new();
    let mut paths = Vec::new();
    for root in roots {
        let discovered = match collect_project_document_files(&root, PROJECT_DOCUMENT_LIMIT) {
            Ok(discovered) => discovered,
            Err(error) => {
                tracing::warn!(
                    project_id,
                    path = %root.display(),
                    "could not scan project documents: {error}"
                );
                continue;
            }
        };
        for path in discovered {
            let key = path
                .canonicalize()
                .unwrap_or_else(|_| path.clone())
                .to_string_lossy()
                .into_owned();
            if seen.insert(key) {
                paths.push(path);
            }
        }
    }
    paths.sort();

    let mut report = ProjectDocumentSyncReport {
        discovered: paths.len(),
        ..Default::default()
    };
    for path in paths {
        if existing
            .iter()
            .find(|source| same_file_locator(&source.locator, &path))
            .is_some_and(|source| source_matches_file(source, &path))
        {
            report.unchanged += 1;
            continue;
        }
        match index_local_document(project_id, &path).await {
            Ok((_source, changed)) => {
                if changed {
                    report.indexed += 1;
                } else {
                    report.unchanged += 1;
                }
            }
            Err(error) => {
                report.failed += 1;
                if report.errors.len() < 8 {
                    let title = path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("document");
                    report.errors.push(format!("{title}: {error}"));
                }
            }
        }
    }
    Ok(report)
}

fn same_file_locator(locator: &str, path: &Path) -> bool {
    let locator_path = PathBuf::from(locator);
    locator_path == path
        || locator_path
            .canonicalize()
            .ok()
            .zip(path.canonicalize().ok())
            .is_some_and(|(left, right)| left == right)
}

fn source_matches_file(source: &GrSource, path: &Path) -> bool {
    let Ok(file) = std::fs::metadata(path) else {
        return false;
    };
    let Some(metadata) = source.metadata.as_ref() else {
        return false;
    };
    if metadata.byte_size != Some(file.len() as i64) {
        return false;
    }
    let modified_at = file
        .modified()
        .ok()
        .map(DateTime::<Utc>::from)
        .map(|value| value.to_rfc3339());
    metadata.modified_at == modified_at && modified_at.is_some()
}

#[tauri::command]
pub async fn gr_sync_project_documents(
    project_id: String,
) -> Result<ProjectDocumentSyncReport, String> {
    sync_project_documents(&project_id).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::db::init_with_connection;
    use rusqlite::Connection;
    use std::io::Write;
    use std::sync::Once;

    static INIT: Once = Once::new();

    fn init_test_db() {
        INIT.call_once(|| {
            let connection = Connection::open_in_memory().expect("open test database");
            let _ = init_with_connection(connection);
        });
    }

    #[test]
    fn freshness_requires_matching_file_size_and_modified_time() {
        let directory = tempfile::tempdir().expect("temp directory");
        let path = directory.path().join("notes.docx");
        std::fs::write(&path, b"document bytes").expect("write document");
        let file = std::fs::metadata(&path).expect("metadata");
        let modified_at = file
            .modified()
            .ok()
            .map(DateTime::<Utc>::from)
            .map(|value| value.to_rfc3339());
        let mut source =
            gr::create_source("project", "doc", "Notes", &path.to_string_lossy(), "text");
        {
            let metadata = source.metadata.as_mut().expect("source metadata");
            metadata.byte_size = Some(file.len() as i64);
            metadata.modified_at = modified_at;
        }

        assert!(source_matches_file(&source, &path));
        source.metadata.as_mut().expect("source metadata").byte_size = Some(1);
        assert!(!source_matches_file(&source, &path));
    }

    #[tokio::test]
    async fn sync_indexes_project_word_documents_once() {
        init_test_db();
        let directory = tempfile::tempdir().expect("temp directory");
        let path = directory.path().join("GlassWork overview.docx");
        let file = std::fs::File::create(&path).expect("create docx");
        let mut archive = zip::ZipWriter::new(file);
        archive
            .start_file(
                "word/document.xml",
                zip::write::SimpleFileOptions::default(),
            )
            .expect("start document xml");
        archive
            .write_all(br#"<w:document><w:body><w:p><w:r><w:t>GlassWork is a desktop AI command center.</w:t></w:r></w:p></w:body></w:document>"#)
            .expect("write document xml");
        archive.finish().expect("finish docx");

        let project_id = format!("project-{}", uuid::Uuid::new_v4());
        let now = Utc::now();
        crate::storage::projects::save_project(&crate::storage::projects::Project {
            id: project_id.clone(),
            name: "Project documents".to_string(),
            working_directory: directory.path().to_string_lossy().into_owned(),
            additional_directories: vec![],
            git_remote_url: None,
            pinned: false,
            sort_order: 0,
            collapsed: false,
            permission_level: "full_access".to_string(),
            project_type: "work".to_string(),
            created_at: now,
            last_activity_at: now,
        })
        .expect("save project");

        let first = sync_project_documents(&project_id)
            .await
            .expect("first sync");
        assert_eq!(first.indexed, 1);
        let sources = gr::list_sources(&project_id).expect("list sources");
        assert_eq!(sources.len(), 1);
        assert!(sources[0]
            .content
            .contains("GlassWork is a desktop AI command center."));

        let second = sync_project_documents(&project_id)
            .await
            .expect("second sync");
        assert_eq!(second.indexed, 0);
        assert_eq!(second.unchanged, 1);
    }

    #[tokio::test]
    async fn sync_reports_the_file_and_reason_when_document_extraction_fails() {
        init_test_db();
        let directory = tempfile::tempdir().expect("temp directory");
        let path = directory.path().join("Unreadable agreement.pdf");
        std::fs::write(&path, b"not a PDF").expect("write invalid PDF");

        let project_id = format!("project-{}", uuid::Uuid::new_v4());
        let now = Utc::now();
        crate::storage::projects::save_project(&crate::storage::projects::Project {
            id: project_id.clone(),
            name: "Project document failure".to_string(),
            working_directory: directory.path().to_string_lossy().into_owned(),
            additional_directories: vec![],
            git_remote_url: None,
            pinned: false,
            sort_order: 0,
            collapsed: false,
            permission_level: "full_access".to_string(),
            project_type: "work".to_string(),
            created_at: now,
            last_activity_at: now,
        })
        .expect("save project");

        let report = sync_project_documents(&project_id)
            .await
            .expect("document sync report");

        assert_eq!(report.discovered, 1);
        assert_eq!(report.failed, 1);
        assert_eq!(report.indexed, 0);
        assert_eq!(report.errors.len(), 1);
        assert!(report.errors[0].contains("Unreadable agreement.pdf"));
        assert!(report.errors[0].contains("Could not extract PDF text"));
    }
}
