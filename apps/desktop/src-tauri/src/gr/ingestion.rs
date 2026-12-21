use chrono::Utc;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use tauri::{AppHandle, Emitter};
use uuid::Uuid;

use super::embed::{queue_embedding_refresh_with_policy, EmbeddingPolicy};
use super::source_policy::validate_source_policy;
use super::IfEmpty;
use crate::document_extract::{
    collect_readable_files, infer_source_type, normalize_folder_file_limit, url_fetch_text,
};
use crate::storage::gr::{self, GrSource};

static INGEST_CANCEL: Lazy<Mutex<HashMap<String, Arc<AtomicBool>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

/// How many jobs extract at once. Each holds a whole document in memory, so
/// a folder drop of forty files waits its turn here instead of starting
/// forty extractions together. A waiting job reads as queued.
const MAX_CONCURRENT_INGESTS: usize = 2;
static INGEST_SLOTS: Lazy<tokio::sync::Semaphore> =
    Lazy::new(|| tokio::sync::Semaphore::new(MAX_CONCURRENT_INGESTS));

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrIngestRequest {
    /// Retained by retry receipts: a bounded task cannot become unpriced cloud work.
    #[serde(default)]
    pub local_embeddings_only: bool,
    pub project_id: String,
    pub kind: String,
    pub title: Option<String>,
    pub text: Option<String>,
    pub url: Option<String>,
    pub path: Option<String>,
    pub folder_path: Option<String>,
    pub file_limit: Option<usize>,
    pub account_id: Option<String>,
    pub item_id: Option<String>,
    pub mime_type: Option<String>,
    /// The run's web policy, set only when the agent's `gr_sources` add
    /// queued this URL source: the fetch then obeys it exactly as the
    /// agent's `url_fetch` does, private-address guard and redirect checks
    /// included. A user's add leaves it unset, because a user adding a
    /// source is itself the act of trust (`source_policy`). Never
    /// serialized, so a retry the user starts from the UI is the user's.
    #[serde(skip)]
    pub agent_web_access: Option<Arc<crate::agent::web_access::WebAccess>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrIngestEvent {
    pub job_id: String,
    pub project_id: String,
    pub status: String,
    pub progress: f32,
    pub message: String,
    pub source_id: Option<String>,
    pub source: Option<GrSource>,
    pub stage: Option<String>,
    pub total_items: Option<usize>,
    pub processed_items: Option<usize>,
    pub source_title: Option<String>,
    pub error_code: Option<String>,
    pub can_retry: bool,
    pub retry_request: Option<GrIngestRequest>,
}

#[derive(Debug, Clone, Default)]
struct IngestEventMeta {
    stage: Option<String>,
    total_items: Option<usize>,
    processed_items: Option<usize>,
    source_title: Option<String>,
    error_code: Option<String>,
    can_retry: bool,
    retry_request: Option<GrIngestRequest>,
}

/// An agent-queued URL source, fetched under the run's web policy: the
/// locator must pass it, and the policy's client refuses private addresses
/// and unapproved redirects.
async fn agent_url_fetch_text(
    access: &crate::agent::web_access::WebAccess,
    locator: &str,
) -> Result<String, String> {
    access.ensure_url_allowed(locator, "Source URL fetch")?;
    crate::document_extract::url_fetch_text_with(&access.http_client()?, locator).await
}

pub(crate) async fn start_ingestion(
    app: AppHandle,
    request: GrIngestRequest,
) -> Result<String, String> {
    if request.project_id.trim().is_empty() {
        return Err("Choose a project before indexing sources.".to_string());
    }

    let job_id = format!("kjob_{}", Uuid::new_v4());
    let cancel = Arc::new(AtomicBool::new(false));
    INGEST_CANCEL.lock().insert(job_id.clone(), cancel.clone());

    emit_ingest(
        &app,
        &job_id,
        &request.project_id,
        "queued",
        0.0,
        "Queued source ingestion.",
        None,
        None,
    );

    let app_for_task = app.clone();
    let job_id_for_task = job_id.clone();
    tauri::async_runtime::spawn(async move {
        // Never closed, so the permit is always granted; a job cancelled
        // while it waited stops at its first cancellation check.
        let _slot = INGEST_SLOTS.acquire().await;
        let result = run_ingestion_job(
            app_for_task.clone(),
            job_id_for_task.clone(),
            request.clone(),
            cancel.clone(),
        )
        .await;
        match result {
            Ok(()) => queue_embedding_refresh_with_policy(
                app_for_task.clone(),
                request.project_id.clone(),
                if request.local_embeddings_only {
                    EmbeddingPolicy::LocalOnly
                } else {
                    EmbeddingPolicy::Configured
                },
            ),
            Err(error) => {
                let status = if error == "Ingestion cancelled." {
                    "cancelled"
                } else {
                    "failed"
                };
                let mut meta = IngestEventMeta {
                    stage: Some(status.to_string()),
                    error_code: Some(ingest_error_code(&error)),
                    ..Default::default()
                };
                if status == "failed" {
                    meta.can_retry = true;
                    meta.retry_request = Some(request.clone());
                }
                emit_ingest_with_meta(
                    &app_for_task,
                    &job_id_for_task,
                    &request.project_id,
                    status,
                    1.0,
                    &error,
                    None,
                    None,
                    meta,
                );
            }
        }
        INGEST_CANCEL.lock().remove(&job_id_for_task);
    });

    Ok(job_id)
}

/// A current in-process producer, not a historical persisted status string.
pub(crate) fn is_active(job_id: &str) -> bool {
    INGEST_CANCEL.lock().contains_key(job_id)
}

pub(crate) async fn cancel_ingestion(job_id: String) -> Result<bool, String> {
    let Some(cancel) = INGEST_CANCEL.lock().get(&job_id).cloned() else {
        return Ok(false);
    };
    cancel.store(true, Ordering::SeqCst);
    Ok(true)
}

async fn run_ingestion_job(
    app: AppHandle,
    job_id: String,
    request: GrIngestRequest,
    cancel: Arc<AtomicBool>,
) -> Result<(), String> {
    match request.kind.as_str() {
        "text" => {
            check_cancelled(&cancel)?;
            validate_source_policy(&request.project_id, "text", None)?;
            let text = request.text.clone().unwrap_or_default();
            if text.trim().is_empty() {
                return Err("Add text before indexing this source.".to_string());
            }
            let title = request.title.as_deref().unwrap_or("Untitled note");
            // The note becomes a real file in the project's sources folder;
            // its path is the locator, so each pasted note is a distinct
            // source and file tools see the same text retrieval indexes.
            let note_path = crate::storage::gr_files::materialize_text(
                &request.project_id,
                &crate::storage::gr_files::safe_file_name(title, "md"),
                text.trim(),
            )?;
            let note_locator = note_path.to_string_lossy().into_owned();
            let mut source =
                create_pending_source(&request.project_id, "note", title, &note_locator, None)?;
            emit_ingest(
                &app,
                &job_id,
                &request.project_id,
                "running",
                0.25,
                "Indexing pasted text.",
                Some(source.id.clone()),
                Some(source.clone()),
            );
            source = match finalize_source(
                source.clone(),
                "note",
                title,
                &note_locator,
                text.trim(),
                Some(&note_locator),
            ) {
                Ok(finalized) => finalized,
                Err(error) => return Err(fail_pending_source(&mut source, error)),
            };
            emit_ingest(
                &app,
                &job_id,
                &request.project_id,
                "completed",
                1.0,
                "Text source indexed.",
                Some(source.id.clone()),
                Some(source),
            );
        }
        "url" => {
            check_cancelled(&cancel)?;
            let url = request
                .url
                .clone()
                .ok_or_else(|| "Use a full http:// or https:// URL.".to_string())?;
            validate_source_policy(&request.project_id, "url", Some(&url))?;
            let title = request
                .title
                .clone()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| url.clone());
            let mut source = create_pending_source(&request.project_id, "web", &title, &url, None)?;
            emit_ingest_with_meta(
                &app,
                &job_id,
                &request.project_id,
                "running",
                0.15,
                "Fetching URL.",
                Some(source.id.clone()),
                Some(source.clone()),
                IngestEventMeta {
                    stage: Some("fetching".to_string()),
                    source_title: Some(title.clone()),
                    ..Default::default()
                },
            );
            let text_result = match &request.agent_web_access {
                Some(access) => agent_url_fetch_text(access, url.trim()).await,
                None => url_fetch_text(url.trim()).await,
            };
            check_cancelled_source(&cancel, &app, &job_id, &request.project_id, &mut source)?;
            let text = match text_result {
                Ok(text) => text,
                Err(error) => return Err(fail_pending_source(&mut source, error)),
            };
            // Snapshot the extracted text into the project's sources folder
            // so file tools and the user can see it. Best-effort: the URL
            // stays the locator (citations, dedup, and domain policy key on
            // it), and a snapshot failure must not fail the ingest.
            let snapshot_path = crate::storage::gr_files::materialize_text(
                &request.project_id,
                &crate::storage::gr_files::safe_file_name(&title, "md"),
                &format!("# {title}\n\nSource: {url}\n\n{}", text.trim()),
            )
            .map_err(|error| {
                tracing::warn!("could not snapshot web source into project folder: {error}");
                error
            })
            .ok()
            .map(|path| path.to_string_lossy().into_owned());
            emit_ingest_with_meta(
                &app,
                &job_id,
                &request.project_id,
                "running",
                0.65,
                "Extracted URL text; saving passages.",
                Some(source.id.clone()),
                Some(source.clone()),
                IngestEventMeta {
                    stage: Some("chunking".to_string()),
                    source_title: Some(title.clone()),
                    ..Default::default()
                },
            );
            source = match finalize_source(
                source.clone(),
                "web",
                &title,
                &url,
                &text,
                snapshot_path.as_deref(),
            ) {
                Ok(finalized) => finalized,
                Err(error) => return Err(fail_pending_source(&mut source, error)),
            };
            emit_ingest(
                &app,
                &job_id,
                &request.project_id,
                "completed",
                1.0,
                "URL source indexed.",
                Some(source.id.clone()),
                Some(source),
            );
        }
        "file" => {
            check_cancelled(&cancel)?;
            validate_source_policy(&request.project_id, "file", None)?;
            let path = request
                .path
                .clone()
                .ok_or_else(|| "Choose a local file before indexing.".to_string())?;
            let title = Path::new(&path)
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("Local source")
                .to_string();
            let source_type = infer_source_type(&path);
            // The copy lands where agent file tools can read it, so the
            // pick must clear the secrets blocklist (.ssh, .aws, key
            // material → Denied). Fuzzy name patterns ("tokenomics.pdf")
            // come back NeedsApproval — a human choosing the file in a
            // native dialog IS that approval, so only hard denials block
            // here. The agent-driven add path has no human pick and gates
            // strictly at its own entry (gr_book_tools).
            let decision = crate::security::sandbox::FileSandbox::new().check_path(
                Path::new(&path),
                crate::security::sandbox::FileOperation::Read,
            );
            if decision == crate::security::sandbox::AccessDecision::Denied {
                return Err(format!(
                    "'{path}' is blocked by the file security policy (protected location or secret-like file)."
                ));
            }
            // Copy the picked file into the project's sources folder first:
            // the project owns its source bytes, so moving or deleting the
            // original can never break re-indexing, previews, or retry, and
            // file tools see the same document retrieval indexes. Re-adding
            // an identical file reuses the same copy, which keeps
            // canonical-locator dedup collapsing re-adds.
            let stored = crate::storage::gr_files::materialize_copy(
                &request.project_id,
                Path::new(&path),
            )?;
            let stored_locator = stored.to_string_lossy().into_owned();
            let mut source = create_pending_source(
                &request.project_id,
                source_type,
                &title,
                &stored_locator,
                None,
            )?;
            emit_ingest_with_meta(
                &app,
                &job_id,
                &request.project_id,
                "running",
                0.10,
                "Extracting local file.",
                Some(source.id.clone()),
                Some(source.clone()),
                IngestEventMeta {
                    stage: Some("extracting".to_string()),
                    source_title: Some(title.clone()),
                    ..Default::default()
                },
            );
            let parsed = match crate::document_extract::parse_local_document(&stored_locator).await
            {
                Ok(parsed) => parsed,
                Err(error) => return Err(fail_pending_source(&mut source, error)),
            };
            if parsed.text.trim().is_empty() {
                return Err(fail_pending_source(
                    &mut source,
                    "No extractable text found.".to_string(),
                ));
            }
            check_cancelled_source(&cancel, &app, &job_id, &request.project_id, &mut source)?;
            emit_ingest_with_meta(
                &app,
                &job_id,
                &request.project_id,
                "running",
                0.75,
                "Extracted local file; saving passages.",
                Some(source.id.clone()),
                Some(source.clone()),
                IngestEventMeta {
                    stage: Some("chunking".to_string()),
                    source_title: Some(title.clone()),
                    ..Default::default()
                },
            );
            source = match finalize_parsed_source(
                source.clone(),
                source_type,
                &title,
                &stored_locator,
                &parsed,
                SourceProvenance {
                    materialized_path: Some(&stored_locator),
                    upload_origin: Some(&path),
                    ..Default::default()
                },
            ) {
                Ok(finalized) => finalized,
                Err(error) => return Err(fail_pending_source(&mut source, error)),
            };
            emit_ingest(
                &app,
                &job_id,
                &request.project_id,
                "completed",
                1.0,
                "Local file indexed.",
                Some(source.id.clone()),
                Some(source),
            );
        }
        "folder" => {
            check_cancelled(&cancel)?;
            validate_source_policy(&request.project_id, "file", None)?;
            let folder_path = request
                .folder_path
                .clone()
                .ok_or_else(|| "Choose a project folder before indexing.".to_string())?;
            let files = collect_readable_files(
                Path::new(&folder_path),
                normalize_folder_file_limit(request.file_limit),
            )
            .map_err(|e| {
                format!(
                    "Could not scan project folder: {}",
                    crate::utils::describe_read_error(&e)
                )
            })?;
            // Never re-ingest the project's own materialized sources: a
            // folder index over the working directory would otherwise
            // duplicate every upload and web snapshot as an independent
            // local source outside its original policy.
            let own_sources_dir =
                crate::storage::gr_files::resolve_sources_dir(&request.project_id).ok();
            let files: Vec<_> = files
                .into_iter()
                .filter(|file| {
                    own_sources_dir
                        .as_ref()
                        .is_none_or(|dir| !file.starts_with(dir))
                })
                .collect();
            if files.is_empty() {
                emit_ingest(
                    &app,
                    &job_id,
                    &request.project_id,
                    "completed",
                    1.0,
                    "No readable files found.",
                    None,
                    None,
                );
                return Ok(());
            }

            let mut indexed_count = 0usize;
            let mut failed_count = 0usize;
            for (index, path) in files.iter().enumerate() {
                check_cancelled(&cancel)?;
                let path_text = path.to_string_lossy().to_string();
                let title = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("Local source")
                    .to_string();
                let source_type = infer_source_type(&path_text);
                let mut source = create_pending_source(
                    &request.project_id,
                    source_type,
                    &title,
                    &path_text,
                    Some(&folder_path),
                )?;
                let base_progress = index as f32 / files.len() as f32;
                emit_ingest_with_meta(
                    &app,
                    &job_id,
                    &request.project_id,
                    "running",
                    base_progress,
                    &format!("Indexing {}.", title),
                    Some(source.id.clone()),
                    Some(source.clone()),
                    IngestEventMeta {
                        stage: Some("extracting".to_string()),
                        total_items: Some(files.len()),
                        processed_items: Some(index),
                        source_title: Some(title.clone()),
                        ..Default::default()
                    },
                );

                match crate::document_extract::parse_local_document(&path_text).await {
                    Ok(parsed) if !parsed.text.trim().is_empty() => {
                        source = finalize_parsed_source(
                            source,
                            source_type,
                            &title,
                            &path_text,
                            &parsed,
                            SourceProvenance {
                                origin_folder: Some(&folder_path),
                                ..Default::default()
                            },
                        )?;
                        indexed_count += 1;
                        emit_ingest_with_meta(
                            &app,
                            &job_id,
                            &request.project_id,
                            "running",
                            (index + 1) as f32 / files.len() as f32,
                            &format!("Indexed {}.", title),
                            Some(source.id.clone()),
                            Some(source),
                            IngestEventMeta {
                                stage: Some("indexed".to_string()),
                                total_items: Some(files.len()),
                                processed_items: Some(index + 1),
                                source_title: Some(title.clone()),
                                ..Default::default()
                            },
                        );
                    }
                    Ok(_) => {
                        failed_count += 1;
                        if source.status == "indexing" {
                            source.status = "failed".to_string();
                            source.summary = "No extractable text found.".to_string();
                            source.updated_at = Utc::now();
                            gr::save_source(&source)
                                .map_err(|e| format!("Failed to save source status: {e}"))?;
                        }
                        emit_ingest_with_meta(
                            &app,
                            &job_id,
                            &request.project_id,
                            "running",
                            base_progress,
                            &format!("No text in {}.", title),
                            Some(source.id.clone()),
                            Some(source),
                            IngestEventMeta {
                                stage: Some("failed_source".to_string()),
                                total_items: Some(files.len()),
                                processed_items: Some(index + 1),
                                source_title: Some(title.clone()),
                                error_code: Some("empty_text".to_string()),
                                ..Default::default()
                            },
                        );
                    }
                    Err(error) => {
                        failed_count += 1;
                        let error_code = ingest_error_code(&error);
                        if source.status == "indexing" {
                            source.status = "failed".to_string();
                            source.summary = error;
                            source.updated_at = Utc::now();
                            gr::save_source(&source)
                                .map_err(|e| format!("Failed to save source status: {e}"))?;
                        }
                        emit_ingest_with_meta(
                            &app,
                            &job_id,
                            &request.project_id,
                            "running",
                            base_progress,
                            &format!("Failed to index {}.", title),
                            Some(source.id.clone()),
                            Some(source),
                            IngestEventMeta {
                                stage: Some("failed_source".to_string()),
                                total_items: Some(files.len()),
                                processed_items: Some(index + 1),
                                source_title: Some(title.clone()),
                                error_code: Some(error_code),
                                ..Default::default()
                            },
                        );
                    }
                }
            }
            emit_ingest_with_meta(
                &app,
                &job_id,
                &request.project_id,
                "completed",
                1.0,
                &folder_completion_message(indexed_count, failed_count, files.len()),
                None,
                None,
                IngestEventMeta {
                    stage: Some("completed".to_string()),
                    total_items: Some(files.len()),
                    processed_items: Some(files.len()),
                    ..Default::default()
                },
            );
        }
        // The agent tool advertises cloud sources, but this build has no
        // connector download pipeline; fail with instructions instead of an
        // "unknown kind" shrug. When a downloader lands, it should fetch the
        // bytes and reuse materialize_copy so cloud files join the same
        // sources folder as local uploads.
        "cloud" => {
            return Err(
                "Cloud-file ingestion is not available in this build. Download the file locally and add it as a file source instead.".to_string(),
            )
        }
        other => {
            return Err(format!(
                "Unknown Grounded Research ingestion job kind: {other}"
            ))
        }
    }

    Ok(())
}

fn folder_completion_message(
    indexed_count: usize,
    failed_count: usize,
    total_count: usize,
) -> String {
    if failed_count == 0 {
        format!(
            "Folder indexing complete: indexed {} source{}.",
            indexed_count,
            if indexed_count == 1 { "" } else { "s" }
        )
    } else {
        format!(
            "Folder indexing complete with {} failed source{}: indexed {}/{}.",
            failed_count,
            if failed_count == 1 { "" } else { "s" },
            indexed_count,
            total_count
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_ingest(
    app: &AppHandle,
    job_id: &str,
    project_id: &str,
    status: &str,
    progress: f32,
    message: &str,
    source_id: Option<String>,
    source: Option<GrSource>,
) {
    emit_ingest_with_meta(
        app,
        job_id,
        project_id,
        status,
        progress,
        message,
        source_id,
        source,
        IngestEventMeta::default(),
    );
}

#[allow(clippy::too_many_arguments)]
fn emit_ingest_with_meta(
    app: &AppHandle,
    job_id: &str,
    project_id: &str,
    status: &str,
    progress: f32,
    message: &str,
    source_id: Option<String>,
    source: Option<GrSource>,
    meta: IngestEventMeta,
) {
    let event = GrIngestEvent {
        job_id: job_id.to_string(),
        project_id: project_id.to_string(),
        status: status.to_string(),
        progress: progress.clamp(0.0, 1.0),
        message: message.to_string(),
        source_id,
        source,
        stage: meta.stage,
        total_items: meta.total_items,
        processed_items: meta.processed_items,
        source_title: meta.source_title,
        error_code: meta.error_code,
        can_retry: meta.can_retry,
        retry_request: meta.retry_request,
    };
    if let Err(error) = crate::storage::gr_ingestion_jobs::upsert_event(&event) {
        tracing::warn!("Failed to persist Grounded Research ingestion job event: {error}");
    }
    let _ = app.emit("gr:ingest", event);
}

fn ingest_error_code(error: &str) -> String {
    let lower = error.to_lowercase();
    if lower.contains("cancel") {
        "cancelled".to_string()
    } else if lower.contains("permission") || lower.contains("denied") {
        "permission".to_string()
    } else if lower.contains("fetch") || lower.contains("url") || lower.contains("request") {
        "network".to_string()
    } else if lower.contains("ocr") {
        "ocr".to_string()
    } else if lower.contains("extract") || lower.contains("text") {
        "extraction".to_string()
    } else {
        "unknown".to_string()
    }
}

fn check_cancelled(cancel: &Arc<AtomicBool>) -> Result<(), String> {
    if cancel.load(Ordering::SeqCst) {
        Err("Ingestion cancelled.".to_string())
    } else {
        Ok(())
    }
}

fn check_cancelled_source(
    cancel: &Arc<AtomicBool>,
    app: &AppHandle,
    job_id: &str,
    project_id: &str,
    source: &mut GrSource,
) -> Result<(), String> {
    if !cancel.load(Ordering::SeqCst) {
        return Ok(());
    }
    source.status = "cancelled".to_string();
    source.summary = "Ingestion cancelled.".to_string();
    source.updated_at = Utc::now();
    gr::save_source(source).map_err(|e| format!("Failed to save cancellation status: {e}"))?;
    emit_ingest(
        app,
        job_id,
        project_id,
        "cancelled",
        1.0,
        "Ingestion cancelled.",
        Some(source.id.clone()),
        Some(source.clone()),
    );
    Err("Ingestion cancelled.".to_string())
}

/// A source saved as "indexing" must never outlive its job in that state —
/// otherwise the sidebar spins forever and agents truthfully report that no
/// usable source exists. Marks the source failed with the error as its
/// summary, persists it, and hands the error back for propagation.
///
/// A source that already reached a terminal state (an existing indexed
/// source being re-ingested) is left untouched: flipping it to "failed"
/// would delete its searchable chunks over what may be a transient error.
fn fail_pending_source(source: &mut GrSource, error: String) -> String {
    if source.status != "indexing" {
        return error;
    }
    source.status = "failed".to_string();
    source.summary = error.clone();
    source.updated_at = Utc::now();
    if let Err(save_error) = gr::save_source(source) {
        return format!("{error} (and failed to record source status: {save_error})");
    }
    error
}

fn create_pending_source(
    project_id: &str,
    source_type: &str,
    title: &str,
    locator: &str,
    origin_folder: Option<&str>,
) -> Result<GrSource, String> {
    if let Some(existing) = gr::find_source_by_canonical_locator(project_id, locator)
        .map_err(|e| format!("Failed to check existing source: {e}"))?
    {
        return Ok(existing);
    }

    let mut source = gr::create_source(
        project_id,
        source_type,
        title.trim().if_empty("Untitled source"),
        locator,
        "",
    );
    apply_origin_folder(&mut source, origin_folder);
    source.status = "indexing".to_string();
    source.summary = "Indexing in background.".to_string();
    gr::save_source(&source).map_err(|e| format!("Failed to create source status: {e}"))?;
    Ok(source)
}

fn finalize_source(
    mut existing: GrSource,
    source_type: &str,
    title: &str,
    locator: &str,
    content: &str,
    materialized_path: Option<&str>,
) -> Result<GrSource, String> {
    let project_id = existing.project_id.clone();
    let previous_materialized = existing
        .metadata
        .as_ref()
        .and_then(|metadata| metadata.materialized_path.clone());
    let mut source = gr::create_source(
        &existing.project_id,
        source_type,
        title.trim().if_empty("Untitled source"),
        locator,
        content.trim(),
    );
    source.id = existing.id;
    source.created_at = existing.created_at;
    source.status = "indexed".to_string();
    apply_materialized_path(&mut source, materialized_path);
    let plan = gr::prepare_source_upsert(source)
        .map_err(|e| format!("Failed to prepare source update: {e}"))?;
    if plan.content_unchanged {
        // No save: unchanged content means the snapshot write above reused
        // the identical existing file, so there is nothing new to record.
        // (Known micro-edge, accepted: if a PRIOR run's snapshot write
        // failed and this unchanged-content run recreated the file, the
        // fresh file goes unrecorded until the content next changes.)
        cleanup_superseded_snapshot(
            &project_id,
            previous_materialized.as_deref(),
            materialized_path,
        );
        return Ok(plan.source);
    }
    existing = plan.source;
    gr::save_source(&existing).map_err(|e| format!("Failed to save indexed source: {e}"))?;
    cleanup_superseded_snapshot(
        &project_id,
        previous_materialized.as_deref(),
        materialized_path,
    );
    Ok(existing)
}

/// When a re-ingest replaced a source's snapshot with a new file, delete
/// the superseded one (guarded to the sources directory) — otherwise every
/// content change strands another "name (N).md" forever. Runs only after a
/// successful save, so a failed update never orphans the still-referenced
/// previous file.
fn cleanup_superseded_snapshot(project_id: &str, previous: Option<&str>, current: Option<&str>) {
    if let (Some(previous), Some(current)) = (previous, current) {
        if previous != current {
            crate::storage::gr_files::remove_materialized(project_id, previous);
        }
    }
}

/// Record where an uploaded file came from so a re-add of the same
/// original is recognized as a refresh of this source rather than a
/// same-name collision (see gr_files::materialize_copy).
fn apply_upload_origin(source: &mut GrSource, upload_origin: Option<&str>) {
    let Some(origin) = upload_origin else {
        return;
    };
    if let Some(metadata) = source.metadata.as_mut() {
        metadata.provider = Some(crate::storage::gr_files::UPLOAD_PROVIDER.to_string());
        metadata.external_item_id = Some(origin.to_string());
    }
}

fn apply_materialized_path(source: &mut GrSource, materialized_path: Option<&str>) {
    let Some(path) = materialized_path else {
        return;
    };
    if let Some(metadata) = source.metadata.as_mut() {
        metadata.materialized_path = Some(path.to_string());
    }
}

fn apply_origin_folder(source: &mut GrSource, origin_folder: Option<&str>) {
    let Some(folder) = origin_folder else {
        return;
    };
    if let Some(metadata) = source.metadata.as_mut() {
        metadata.provider = Some("folder".to_string());
        metadata.external_item_id = Some(folder.to_string());
    }
}

/// Provenance stamped onto a finalized source: which folder index produced
/// it, where its bytes were materialized, and which original file it came
/// from (the refresh key for re-added uploads).
#[derive(Default, Clone, Copy)]
struct SourceProvenance<'a> {
    origin_folder: Option<&'a str>,
    materialized_path: Option<&'a str>,
    upload_origin: Option<&'a str>,
}

fn finalize_parsed_source(
    existing: GrSource,
    source_type: &str,
    title: &str,
    locator: &str,
    parsed: &crate::document_extract::ParsedDocument,
    provenance: SourceProvenance<'_>,
) -> Result<GrSource, String> {
    let mut source = gr::create_source(
        &existing.project_id,
        source_type,
        title.trim().if_empty("Untitled source"),
        locator,
        parsed.text.trim(),
    );
    source.id = existing.id;
    source.created_at = existing.created_at;
    source.status = "indexed".to_string();
    apply_origin_folder(&mut source, provenance.origin_folder);
    apply_materialized_path(&mut source, provenance.materialized_path);
    apply_upload_origin(&mut source, provenance.upload_origin);
    source.metadata = source.metadata.map(|mut metadata| {
        metadata.extraction_backend = parsed.telemetry.backend.clone();
        metadata.extraction_quality = parsed.extraction_quality();
        metadata
    });
    let plan = gr::prepare_source_upsert(source)
        .map_err(|e| format!("Failed to prepare source update: {e}"))?;
    gr::commit_parsed_source(&plan, parsed)
        .map_err(|error| format!("Failed to commit indexed source: {error}"))?;
    source = plan.source;
    Ok(source)
}

#[cfg(test)]
mod tests {
    #[test]
    fn retry_receipts_preserve_the_bounded_embedding_policy() {
        let request: super::GrIngestRequest = serde_json::from_value(
            serde_json::json!({"projectId":"synthetic","kind":"text","localEmbeddingsOnly":true}),
        )
        .unwrap();
        let saved = serde_json::to_value(&request).unwrap();
        assert_eq!(saved["localEmbeddingsOnly"], true);
        let restored: super::GrIngestRequest = serde_json::from_value(saved).unwrap();
        assert!(restored.local_embeddings_only);
    }

    use super::*;
    use crate::agent::web_access::WebAccess;

    /// An agent-queued URL source obeys the run's web policy: a private
    /// address is refused before anything is fetched.
    #[tokio::test]
    async fn agent_url_sources_obey_the_run_web_policy() {
        let error = agent_url_fetch_text(&WebAccess::unrestricted(), "http://127.0.0.1:9/notes")
            .await
            .unwrap_err();
        assert!(error.contains("is a loopback address"), "{error}");
    }
}
