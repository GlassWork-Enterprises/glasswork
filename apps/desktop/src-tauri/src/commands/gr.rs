use chrono::Utc;
use parking_lot::Mutex;
use std::sync::Arc;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_shell::ShellExt;
use uuid::Uuid;

use crate::document_extract::url_fetch_text;
use crate::gr::answer::{
    build_grounded_answer_messages_for_provider, claims_for_citations,
    deterministic_grounded_answer, local_evidence_rerank, rerank_evidence, resolve_gr_provider,
    verified_candidate, CandidateCheck,
};
use crate::gr::embed::{query_embedding_if_indexed_with_policy, EmbeddingPolicy};
use crate::gr::source_policy::validate_source_policy;
use crate::gr::IfEmpty;
use crate::llm::{ChatClient, LlmManager, ModelTarget};
use crate::storage::gr::{self, GrAnalysis, GrMemoDraft, GrPage, GrSource, GrSourcePolicy};
use crate::storage::settings::ProviderSettings;

#[tauri::command]
pub async fn gr_get_source_policy(project_id: String) -> Result<GrSourcePolicy, String> {
    gr::get_source_policy(&project_id)
        .map_err(|e| format!("Failed to load Grounded Research source policy: {e}"))
}

/// True when the user has saved a source policy for this project. Lets the
/// frontend distinguish "unset" (Grounded Research defaults to trusted-only)
/// from a saved policy, which `gr_get_source_policy` synthesizes away.
#[tauri::command]
pub async fn gr_source_policy_is_saved(project_id: String) -> Result<bool, String> {
    gr::find_source_policy(&project_id)
        .map(|policy| policy.is_some())
        .map_err(|e| format!("Failed to load Grounded Research source policy: {e}"))
}

#[tauri::command]
pub async fn gr_save_source_policy(policy: GrSourcePolicy) -> Result<GrSourcePolicy, String> {
    gr::save_source_policy(&policy)
        .map_err(|e| format!("Failed to save Grounded Research source policy: {e}"))
}

#[tauri::command]
pub async fn gr_add_text_source(
    project_id: String,
    title: String,
    text: String,
) -> Result<GrSource, String> {
    validate_source_policy(&project_id, "text", None)?;
    if text.trim().is_empty() {
        return Err("Add text before indexing this source.".to_string());
    }
    let source = gr::create_source(
        &project_id,
        "note",
        title.trim().if_empty("Untitled note"),
        "manual:text",
        text.trim(),
    );
    gr::save_source(&source).map_err(|e| format!("Failed to save source: {e}"))?;
    Ok(source)
}

#[tauri::command]
pub async fn gr_add_local_source(project_id: String, path: String) -> Result<GrSource, String> {
    validate_source_policy(&project_id, "file", None)?;
    super::gr_project_documents::index_local_document(&project_id, std::path::Path::new(&path))
        .await
        .map(|(source, _changed)| source)
}

#[tauri::command]
pub async fn gr_add_url_source(
    project_id: String,
    url: String,
    title: Option<String>,
) -> Result<GrSource, String> {
    let trimmed = url.trim();
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Err("Use a full http:// or https:// URL.".to_string());
    }
    validate_source_policy(&project_id, "url", Some(trimmed))?;
    fetch_and_save_url_source(&project_id, trimmed, title).await
}

#[tauri::command]
pub async fn gr_delete_source(project_id: String, source_id: String) -> Result<(), String> {
    let deleted = gr::delete_source(&project_id, &source_id)
        .map_err(|e| format!("Failed to delete source: {e}"))?;
    if deleted {
        Ok(())
    } else {
        Err("Source was not found in this project.".to_string())
    }
}

#[tauri::command]
pub async fn gr_delete_sources(project_id: String, source_ids: Vec<String>) -> Result<(), String> {
    for source_id in &source_ids {
        gr::delete_source(&project_id, source_id)
            .map_err(|e| format!("Failed to delete source: {e}"))?;
    }
    Ok(())
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GrOpenSourceResponse {
    kind: &'static str,
}

#[tauri::command]
pub async fn gr_open_source(
    app: AppHandle,
    project_id: String,
    source_id: String,
) -> Result<GrOpenSourceResponse, String> {
    let source = gr::list_sources(&project_id)
        .map_err(|error| format!("Failed to load source: {error}"))?
        .into_iter()
        .find(|source| source.id == source_id)
        .ok_or_else(|| "Source was not found in this project.".to_string())?;

    let materialized_path = source
        .metadata
        .as_ref()
        .and_then(|metadata| metadata.materialized_path.as_deref())
        .filter(|path| std::path::Path::new(path).is_file());
    let locator_path = std::path::Path::new(&source.locator);
    let (target, kind) =
        if source.locator.starts_with("https://") || source.locator.starts_with("http://") {
            (source.locator.clone(), "url")
        } else if let Some(path) = materialized_path {
            (path.to_string(), "file")
        } else if locator_path.is_file() {
            (source.locator.clone(), "file")
        } else {
            return Err("This source does not have a local file or web page to open.".to_string());
        };

    #[allow(deprecated)]
    app.shell()
        .open(target, None)
        .map_err(|error| format!("Failed to open source: {error}"))?;
    Ok(GrOpenSourceResponse { kind })
}

async fn fetch_and_save_url_source(
    project_id: &str,
    trimmed: &str,
    title: Option<String>,
) -> Result<GrSource, String> {
    // YouTube branch — fetch the timed-text track instead of HTML.
    if let Some(video_id) = extract_youtube_video_id(trimmed) {
        let (transcript, video_title) = fetch_youtube_transcript(&video_id).await?;
        let resolved_title = title
            .filter(|value| !value.trim().is_empty())
            .or(video_title)
            .unwrap_or_else(|| format!("YouTube video {video_id}"));
        let mut source =
            gr::create_source(project_id, "video", &resolved_title, trimmed, &transcript);
        attach_web_snapshot(
            &mut source,
            project_id,
            &resolved_title,
            trimmed,
            &transcript,
        );
        gr::save_source(&source).map_err(|e| format!("Failed to save source: {e}"))?;
        return Ok(source);
    }

    let text = url_fetch_text(trimmed).await?;
    let resolved_title = title
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| trimmed.to_string());
    let mut source = gr::create_source(project_id, "web", &resolved_title, trimmed, &text);
    attach_web_snapshot(&mut source, project_id, &resolved_title, trimmed, &text);
    gr::save_source(&source).map_err(|e| format!("Failed to save source: {e}"))?;
    Ok(source)
}

/// Best-effort snapshot into the project's sources folder for web-ish
/// sources created outside the ingestion pipeline, mirroring the URL arm in
/// gr_jobs. The URL stays the locator; a snapshot failure must not
/// fail the import.
fn attach_web_snapshot(
    source: &mut GrSource,
    project_id: &str,
    title: &str,
    url: &str,
    text: &str,
) {
    let snapshot = crate::storage::gr_files::materialize_text(
        project_id,
        &crate::storage::gr_files::safe_file_name(title, "md"),
        &format!("# {title}\n\nSource: {url}\n\n{}", text.trim()),
    );
    match snapshot {
        Ok(path) => {
            if let Some(metadata) = source.metadata.as_mut() {
                metadata.materialized_path = Some(path.to_string_lossy().into_owned());
            }
        }
        Err(error) => {
            tracing::warn!("could not snapshot web source into project folder: {error}");
        }
    }
}

fn extract_youtube_video_id(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    let host = parsed.host_str()?.to_lowercase();
    if host == "youtu.be" {
        let segment = parsed.path_segments()?.next()?;
        if !segment.is_empty() {
            return Some(segment.to_string());
        }
    }
    if host.ends_with("youtube.com") || host.ends_with("youtube-nocookie.com") {
        if let Some(v) = parsed
            .query_pairs()
            .find(|(k, _)| k == "v")
            .map(|(_, v)| v.to_string())
        {
            if !v.is_empty() {
                return Some(v);
            }
        }
        // /embed/<id> and /shorts/<id>
        let mut segs = parsed.path_segments()?;
        let first = segs.next()?;
        if first == "embed" || first == "shorts" || first == "v" || first == "live" {
            if let Some(id) = segs.next() {
                if !id.is_empty() {
                    return Some(id.to_string());
                }
            }
        }
    }
    None
}

async fn fetch_youtube_transcript(video_id: &str) -> Result<(String, Option<String>), String> {
    let client = crate::utils::shared_http_client();
    // Try the public timedtext endpoint first.
    let url = format!("https://www.youtube.com/api/timedtext?v={video_id}&lang=en",);
    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("Failed to reach YouTube: {e}"))?;
    let body = resp
        .text()
        .await
        .map_err(|e| format!("Failed to read YouTube response: {e}"))?;

    if body.trim().is_empty() {
        return Err(format!(
            "YouTube did not return a public English transcript for video {video_id}. \
             Captions may be disabled or in another language."
        ));
    }

    // Parse the timedtext XML; very forgiving.
    let mut transcript = String::new();
    for line in body.lines() {
        if let Some(start_idx) = line.find("<text") {
            let after = &line[start_idx..];
            // start="123.45"
            let start_secs = after
                .find("start=\"")
                .and_then(|i| {
                    let rest = &after[i + 7..];
                    rest.find('"').map(|end| &rest[..end])
                })
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(0.0);
            // text body between > and </text>
            if let (Some(open), Some(close)) = (after.find('>'), after.rfind("</text>")) {
                let inner = &after[open + 1..close];
                let cleaned = decode_xml(inner);
                if !cleaned.trim().is_empty() {
                    transcript.push_str(&format!("[{}] {}\n", format_seconds(start_secs), cleaned));
                }
            }
        }
    }

    if transcript.is_empty() {
        return Err(format!(
            "Could not parse YouTube transcript for video {video_id}."
        ));
    }
    Ok((transcript, None))
}

fn format_seconds(secs: f64) -> String {
    let total = secs.max(0.0) as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

fn decode_xml(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
}

/// A one-shot Grounded Research answer for a run whose own answer needs
/// rescuing. `provider` is the run's: every model call answering it stays
/// on that provider (POL-03).
#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrAnalyzeRequest {
    #[serde(default)]
    pub origin_node_id: Option<String>,
    pub session_id: String,
    pub project_id: String,
    pub query: String,
    pub mode: String,
    pub provider: ProviderSettings,
}

#[tauri::command]
pub async fn gr_analyze(
    app: AppHandle,
    request: GrAnalyzeRequest,
    llm_manager: State<'_, Arc<Mutex<LlmManager>>>,
) -> Result<GrAnalysis, String> {
    let session = crate::storage::sessions::get_session(&request.session_id)
        .await
        .map_err(|error| error.to_string())?
        .ok_or("Grounded Research rescue requires its originating session.")?;
    if session.project_id.as_deref() != Some(request.project_id.as_str()) {
        return Err("Grounded Research rescue session does not belong to this project.".into());
    }
    let configured = crate::storage::settings::get_settings(&app)
        .await
        .map_err(|error| error.to_string())?
        .agent
        .max_budget_usd;
    let spending = crate::spending::SpendingScope::for_task(
        app.path()
            .app_data_dir()
            .map_err(|error| error.to_string())?
            .join("run-spending.sqlite3"),
        crate::spending::SpendingScope::identity(None, &request.session_id),
        None,
        configured,
        false,
    )
    .map_err(|error| error.to_string())?;
    run_gr_analysis(&app, request, None, spending, llm_manager.inner()).await
}

async fn run_gr_analysis(
    app: &AppHandle,
    request: GrAnalyzeRequest,
    source_scope: Option<&[String]>,
    spending: Option<crate::spending::SpendingScope>,
    llm_manager: &Arc<Mutex<LlmManager>>,
) -> Result<GrAnalysis, String> {
    let project_id = request.project_id.as_str();
    let query = request.query.as_str();
    let mode = request.mode.as_str();
    let embedding_policy = if spending.is_some() {
        EmbeddingPolicy::LocalOnly
    } else {
        EmbeddingPolicy::Configured
    };
    let synced = match super::gr_project_documents::sync_project_documents(project_id).await {
        Ok(report) => report,
        Err(error) => {
            tracing::warn!(
                project_id,
                "could not synchronize project documents before Grounded Research: {error}"
            );
            Default::default()
        }
    };
    if synced.indexed > 0 {
        crate::gr::embed::queue_embedding_refresh_with_policy(
            app.clone(),
            project_id.to_string(),
            embedding_policy,
        );
    }
    let trimmed_query = query.trim();
    // Rescue is scoped to the original question and project in the request.
    // The project's active branch can change while the originating run is working.
    let mut analysis = if let Some(source_scope) = source_scope {
        gr::analyze_source_ids(project_id, trimmed_query, mode, source_scope)
            .map_err(|e| format!("Failed to run Grounded Research analysis: {e}"))?
    } else if synced.indexed > 0 {
        // Newly discovered documents do not have embeddings yet. Use the
        // lexical index for this turn so the first question can retrieve
        // them immediately while embedding refresh runs in the background.
        gr::analyze(project_id, trimmed_query, mode)
            .map_err(|e| format!("Failed to run Grounded Research analysis: {e}"))?
    } else if let Some((embedding_model, query_embedding)) =
        query_embedding_if_indexed_with_policy(app, project_id, trimmed_query, embedding_policy)
            .await
    {
        gr::analyze_with_embedding(
            project_id,
            trimmed_query,
            mode,
            &embedding_model,
            &query_embedding,
        )
        .or_else(|_| gr::analyze(project_id, trimmed_query, mode))
        .map_err(|e| format!("Failed to run Grounded Research analysis: {e}"))?
    } else {
        gr::analyze(project_id, trimmed_query, mode)
            .map_err(|e| format!("Failed to run Grounded Research analysis: {e}"))?
    };
    analysis.query = trimmed_query.to_string();

    if analysis.unsupported || analysis.citations.is_empty() {
        record_gr_work_tree(&request, &analysis);
        return Ok(analysis);
    }

    let provider = resolve_gr_provider(request.provider.clone());

    let raw_manager = llm_manager.lock().clone();
    let manager: Arc<dyn ChatClient> = match spending {
        Some(scope) => Arc::new(crate::llm::budgeted::BudgetedChatClient::new(
            &raw_manager,
            scope,
        )),
        None => Arc::new(raw_manager),
    };
    let verified_citations = rerank_evidence(
        manager.as_ref(),
        &provider,
        trimmed_query,
        mode,
        &analysis.citations,
    )
    .await
    .map_err(|error| error.to_string())?
    .unwrap_or_else(|| local_evidence_rerank(trimmed_query, &analysis.citations));

    if verified_citations.is_empty() {
        analysis.unsupported = true;
        analysis.citations = Vec::new();
        analysis.claims = Vec::new();
        analysis.answer = "Not found in sources.".to_string();
        gr::retain_analysis_evidence_for_citations(&mut analysis);
        record_gr_work_tree(&request, &analysis);
        return Ok(analysis);
    }

    analysis.citations = verified_citations;
    gr::retain_analysis_evidence_for_citations(&mut analysis);
    analysis.claims = claims_for_citations(&analysis.citations, trimmed_query);
    analysis.unsupported = false;
    analysis.answer = deterministic_grounded_answer(mode, &analysis.citations);

    let messages = build_grounded_answer_messages_for_provider(
        trimmed_query,
        mode,
        &analysis.citations,
        &provider,
    );
    let response = manager
        .chat_one_shot(
            ModelTarget::new(
                &provider.provider_type,
                &provider.model,
                provider.api_key.as_deref(),
                provider.base_url.as_deref(),
            ),
            messages,
            None,
        )
        .await;

    let response = match response {
        Ok(response) => response,
        Err(error)
            if error
                .downcast_ref::<crate::spending::SpendingDenied>()
                .is_some() =>
        {
            return Err(error.to_string())
        }
        Err(_) => {
            record_gr_work_tree(&request, &analysis);
            return Ok(analysis);
        }
    };

    match verified_candidate(
        manager.as_ref(),
        &provider,
        trimmed_query,
        &response,
        &analysis.citations,
    )
    .await
    .map_err(|error| error.to_string())?
    {
        CandidateCheck::Supported(answer) => {
            analysis.answer = answer.to_owned();
            analysis.answered_by = Some(format!("{}/{}", provider.provider_type, response.model));
        }
        CandidateCheck::Rejected => {}
        CandidateCheck::NotChecked => analysis.answer_check_failed = true,
    }

    record_gr_work_tree(&request, &analysis);
    Ok(analysis)
}

fn record_gr_work_tree(request: &GrAnalyzeRequest, analysis: &GrAnalysis) {
    use crate::storage::work_tree::{
        record_child_if_parent_active, record_node, record_node_on_session_branch,
        WorkTreeNodeInput,
    };
    let project_id = &request.project_id;
    let query = request.query.trim();
    let mode = &request.mode;

    let prompt = record_node_on_session_branch(WorkTreeNodeInput {
        surface: "workroom".to_string(),
        project_id: Some(project_id.to_string()),
        session_id: Some(request.session_id.clone()),
        parent_id: request.origin_node_id.clone(),
        kind: "user_prompt".to_string(),
        title: Some("Grounded Research question".to_string()),
        summary: Some(query.to_string()),
        body: Some(query.to_string()),
        label: None,
        status: None,
        external_id: None,
        metadata: serde_json::json!({
            "mode": mode,
            "queryPlan": &analysis.query_plan,
        }),
        make_active: true,
    });
    let Ok(prompt) = prompt else {
        return;
    };

    let evidence_summary = if analysis.citations.is_empty() {
        "No supporting source passages found.".to_string()
    } else {
        format!(
            "Retrieved {} source passage{}.",
            analysis.citations.len(),
            if analysis.citations.len() == 1 {
                ""
            } else {
                "s"
            }
        )
    };
    let evidence = record_child_if_parent_active(WorkTreeNodeInput {
        surface: "workroom".to_string(),
        project_id: Some(project_id.to_string()),
        session_id: Some(request.session_id.clone()),
        parent_id: Some(prompt.id.clone()),
        kind: "evidence_step".to_string(),
        title: Some("Evidence selection".to_string()),
        summary: Some(evidence_summary),
        body: Some(
            analysis
                .citations
                .iter()
                .map(|citation| {
                    format!(
                        "[{}] {} - {}",
                        citation.id, citation.source_title, citation.excerpt
                    )
                })
                .collect::<Vec<_>>()
                .join("\n"),
        ),
        label: None,
        status: Some(
            if analysis.unsupported {
                "blocked"
            } else {
                "ok"
            }
            .to_string(),
        ),
        external_id: None,
        metadata: serde_json::json!({
            "citationCount": analysis.citations.len(),
            "claimCount": analysis.claims.len(),
            "unsupported": analysis.unsupported,
            "evidenceCoverage": &analysis.evidence_set.coverage,
            "candidateCount": analysis.evidence_set.candidates.len(),
            "rejectedCount": analysis.evidence_set.rejected.len(),
        }),
        make_active: true,
    });
    let evidence_parent = evidence.as_ref().map(|node| node.id.clone()).ok();
    if let Ok(evidence_node) = evidence {
        for citation in analysis.citations.iter().take(12) {
            let _ = record_node(WorkTreeNodeInput {
                surface: "workroom".to_string(),
                project_id: Some(project_id.to_string()),
                session_id: Some(request.session_id.clone()),
                parent_id: Some(evidence_node.id.clone()),
                kind: "citation".to_string(),
                title: Some(citation.source_title.clone()),
                summary: Some(citation.excerpt.clone()),
                body: Some(citation.excerpt.clone()),
                label: None,
                status: None,
                external_id: Some(citation.id.clone()),
                metadata: serde_json::json!({
                    "citationId": citation.id,
                    "sourceId": citation.source_id,
                    "location": citation.location,
                }),
                make_active: false,
            });
        }
    }

    let _ = record_child_if_parent_active(WorkTreeNodeInput {
        surface: "workroom".to_string(),
        project_id: Some(project_id.to_string()),
        session_id: Some(request.session_id.clone()),
        parent_id: evidence_parent.or(Some(prompt.id)),
        kind: "answer".to_string(),
        title: Some("Grounded Research answer".to_string()),
        summary: Some(analysis.answer.clone()),
        body: Some(analysis.answer.clone()),
        label: None,
        status: Some(
            if analysis.unsupported {
                "blocked"
            } else {
                "ok"
            }
            .to_string(),
        ),
        external_id: None,
        metadata: serde_json::json!({
            "mode": mode,
            "citationCount": analysis.citations.len(),
            "claimCount": analysis.claims.len(),
            "unsupported": analysis.unsupported,
        }),
        make_active: true,
    });
}

#[tauri::command]
pub async fn gr_save_page(
    project_id: String,
    page_id: Option<String>,
    title: String,
    body: String,
) -> Result<GrPage, String> {
    let id = page_id.unwrap_or_else(|| format!("kp_{}", Uuid::new_v4()));
    let existing =
        gr::get_page(&project_id, &id).map_err(|e| format!("Failed to load page: {e}"))?;
    let page = GrPage {
        id,
        project_id,
        title: title.trim().if_empty("Untitled page").to_string(),
        body: body.trim().if_empty("Add grounded notes here.").to_string(),
        status: if existing.is_some() {
            "edited"
        } else {
            "draft"
        }
        .to_string(),
        source_ids: existing
            .as_ref()
            .map(|page| page.source_ids.clone())
            .unwrap_or_default(),
        claim_ids: existing
            .as_ref()
            .map(|page| page.claim_ids.clone())
            .unwrap_or_default(),
        updated_at: Utc::now(),
    };
    gr::save_page(&page).map_err(|e| format!("Failed to save page: {e}"))?;
    Ok(page)
}

#[tauri::command]
pub async fn gr_generate_artifact(
    project_id: String,
    title: String,
    query: String,
    artifact_type: String,
) -> Result<GrMemoDraft, String> {
    if let Err(error) = super::gr_project_documents::sync_project_documents(&project_id).await {
        tracing::warn!(
            project_id,
            "could not refresh project documents before generating a research document: {error}"
        );
    }
    gr::generate_research_artifact(
        &project_id,
        title.trim().if_empty("Grounded Research document"),
        query.trim().if_empty("Summarize the indexed sources"),
        artifact_type.trim().if_empty("memo"),
    )
    .map_err(|e| format!("Failed to generate research document: {e}"))
}

#[cfg(test)]
mod rescue_tree_tests {
    use super::*;
    use crate::storage::work_tree::{load_tree, record_node, WorkTreeNodeInput, WorkTreeScope};

    #[test]
    fn delayed_research_attaches_its_question_evidence_and_answer_to_the_origin_branch() {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let project_id = uuid::Uuid::new_v4().to_string();
        let record = |session: &str| {
            record_node(WorkTreeNodeInput {
                project_id: Some(project_id.clone()),
                session_id: Some(session.into()),
                surface: "workroom".into(),
                parent_id: None,
                kind: "user_prompt".into(),
                title: None,
                summary: Some(session.into()),
                body: None,
                label: None,
                status: None,
                external_id: None,
                metadata: serde_json::json!({}),
                make_active: true,
            })
            .unwrap()
        };
        let origin = record("research");
        let request = GrAnalyzeRequest {
            origin_node_id: Some(origin.id.clone()),
            session_id: "research".into(),
            project_id: project_id.clone(),
            query: "What was billed?".into(),
            mode: "ask".into(),
            provider: ProviderSettings {
                provider_type: "ollama".into(),
                model: "fixture".into(),
                base_url: None,
            },
        };
        let foreign = record("different-session");
        let analysis = GrAnalysis {
            answer: "The invoice total is 125 [1].".into(),
            citations: vec![gr::ConversationCitation {
                id: "kc_1".into(),
                source_title: "Invoice".into(),
                excerpt: "Total 125.".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        record_gr_work_tree(&request, &analysis);
        let tree = load_tree(WorkTreeScope {
            surface: "workroom".into(),
            project_id: Some(project_id),
            session_id: None,
        })
        .unwrap();
        assert_eq!(tree.active_node_id.as_deref(), Some(foreign.id.as_str()));
        let children = &tree.nodes[0].children;
        assert!(children
            .iter()
            .find(|n| n.id == foreign.id)
            .unwrap()
            .children
            .is_empty());
        let prompt = children.iter().find(|n| n.id != foreign.id).unwrap();
        assert_eq!(prompt.parent_id.as_ref(), Some(&origin.id));
        assert_eq!(prompt.body, request.query);
        let evidence = &prompt.children[0];
        assert_eq!(evidence.kind, "evidence_step");
        assert_eq!(
            evidence
                .children
                .iter()
                .find(|n| n.kind == "answer")
                .unwrap()
                .body,
            analysis.answer
        );
        assert_eq!(
            evidence
                .children
                .iter()
                .find(|n| n.kind == "citation")
                .unwrap()
                .body,
            "Total 125."
        );
        assert!([prompt, evidence]
            .into_iter()
            .chain(evidence.children.iter())
            .all(|node| node.session_id.as_deref() == Some("research")));
    }
}
