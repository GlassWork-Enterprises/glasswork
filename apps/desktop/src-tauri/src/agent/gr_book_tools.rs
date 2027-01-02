//! # GR book delegates behind `search` (scope `corpus`) and `gr_sources`
//!
//! GR book operations run directly against the active project's durable
//! source storage and ingestion pipeline. There is no separate in-memory
//! grounding path anymore. The registry exposes those public facades to every
//! profile whose run has a project; source adds are gated by the
//! per-project source policy and fail closed.

use super::context_window::DEFAULT_CONTEXT_WINDOW_TOKENS;
use super::evidence::EvidenceRecord;
use super::grounding::GroundingLedger;
use super::tools::{Tool, ToolEffect, ToolIntent, ToolOutcome, ToolResourceIntent, ToolResult};
use super::types::ToolCategory;
use super::web_access::WebAccess;
use crate::gr::embed::{query_embedding_if_indexed_with_policy, EmbeddingPolicy};
use crate::gr::ingestion::{start_ingestion, GrIngestRequest};
use crate::security::sandbox::FileOperation;
use crate::storage::gr_packing::{
    default_result_count, pack_evidence, EvidenceHeader, PackableEvidence,
};
use crate::storage::{gr, gr_ingestion_jobs};
use async_trait::async_trait;
use parking_lot::Mutex;
use std::collections::BTreeSet;
use std::sync::Arc;

const HARD_MAX_RESULTS: usize = 20;

pub struct GrBookContext {
    pub(crate) embedding_policy: EmbeddingPolicy,
    pub app: Option<tauri::AppHandle>,
    pub project_id: Option<String>,
    /// Per-run retrieval ledger. Queries record the citations they showed;
    /// the loop enforces grounding from it on Grounded Research runs.
    pub grounding: Option<Arc<Mutex<GroundingLedger>>>,
    /// Context window of the run's model; None falls back to the
    /// conservative default. Sizes retrieval breadth and evidence packing.
    pub context_window_tokens: Option<u32>,
    /// The run's web policy. A URL source the agent adds is fetched under
    /// it (`GrIngestRequest::agent_web_access`); without a run it is the
    /// open web, which still refuses private addresses.
    pub web_access: Arc<WebAccess>,
}

impl GrBookContext {
    pub fn new(project_id: Option<String>) -> Self {
        Self {
            embedding_policy: EmbeddingPolicy::Configured,
            app: None,
            project_id: project_id.filter(|value| !value.trim().is_empty()),
            grounding: None,
            context_window_tokens: None,
            web_access: Arc::new(WebAccess::unrestricted()),
        }
    }

    pub(crate) fn with_embedding_policy(mut self, policy: EmbeddingPolicy) -> Self {
        self.embedding_policy = policy;
        self
    }
    pub fn with_web_access(mut self, web_access: Arc<WebAccess>) -> Self {
        self.web_access = web_access;
        self
    }

    pub fn with_app(mut self, app: tauri::AppHandle) -> Self {
        self.app = Some(app);
        self
    }

    pub fn with_grounding(mut self, grounding: Arc<Mutex<GroundingLedger>>) -> Self {
        self.grounding = Some(grounding);
        self
    }

    pub fn with_context_window(mut self, context_window_tokens: Option<u32>) -> Self {
        self.context_window_tokens = context_window_tokens;
        self
    }

    fn context_window(&self) -> usize {
        self.context_window_tokens
            .unwrap_or(DEFAULT_CONTEXT_WINDOW_TOKENS) as usize
    }

    fn require_project_id(&self) -> Result<&str, ToolResult> {
        self.project_id.as_deref().ok_or_else(|| {
            ToolResult::error(
                "Select a project before using GR book tools so they have a durable source scope."
                    .to_string(),
            )
        })
    }
}

pub struct QueryGrBookTool {
    ctx: Arc<GrBookContext>,
}

impl QueryGrBookTool {
    pub fn new(ctx: Arc<GrBookContext>) -> Self {
        Self { ctx }
    }

    /// Record what this query showed the model and return each citation's
    /// run-stable display number. Cross-profile bookkeeping; enforcement
    /// happens in the loop and only for Grounded Research. Without a ledger
    /// (tests, detached contexts) numbers fall back to positional.
    fn record_grounding(&self, shown: &[EvidenceRecord]) -> Vec<usize> {
        match &self.ctx.grounding {
            Some(ledger) => ledger.lock().record_grounded_query(shown),
            None => (1..=shown.len()).collect(),
        }
    }
}

#[async_trait]
impl Tool for QueryGrBookTool {
    fn name(&self) -> &str {
        "query_gr_book"
    }

    fn description(&self) -> &str {
        "Search the active project's ingested sources and return grounded passages with citations."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "Natural-language search query." },
                "max_results": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": HARD_MAX_RESULTS,
                    "description": "Number of cited passages to return (default adapts to the model's context window, capped at 20)."
                },
                "source_filters": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Optional source ids, titles, or locators to restrict the search."
                }
            },
            "required": ["query"]
        })
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Read
    }

    fn side_effects(&self) -> &str {
        "Reads from the active project's ingested sources. No data is written."
    }

    async fn execute(&self, input: serde_json::Value) -> ToolResult {
        let project_id = match self.ctx.require_project_id() {
            Ok(project_id) => project_id,
            Err(error) => return error,
        };
        let query = match input.get("query").and_then(|value| value.as_str()) {
            Some(query) if !query.trim().is_empty() => query.trim().to_string(),
            _ => {
                return ToolResult::error("missing or empty 'query' parameter");
            }
        };
        let context_window = self.ctx.context_window();
        let max_results = input
            .get("max_results")
            .and_then(|value| value.as_u64())
            .map(|value| (value as usize).clamp(1, HARD_MAX_RESULTS))
            .unwrap_or_else(|| default_result_count(context_window));
        let source_filters = input
            .get("source_filters")
            .and_then(|value| value.as_array())
            .map(|filters| {
                filters
                    .iter()
                    .filter_map(|value| value.as_str().map(|text| text.trim().to_string()))
                    .filter(|value| !value.is_empty())
                    .collect::<Vec<_>>()
            })
            .filter(|filters| !filters.is_empty());

        // Dense parity with the panel path: embed the query against the
        // best-covered indexed model. Tests build the context without an
        // app handle and fall back to lexical-only retrieval.
        let embedding = match self.ctx.app.as_ref() {
            Some(app) => {
                query_embedding_if_indexed_with_policy(
                    app,
                    project_id,
                    &query,
                    self.ctx.embedding_policy,
                )
                .await
            }
            None => None,
        };
        let embedding_ref = embedding
            .as_ref()
            .map(|(model, vector)| (model.as_str(), vector.as_slice()));

        match gr::analyze_in_scope_with_options(
            project_id,
            &query,
            "ask",
            source_filters.as_deref(),
            embedding_ref,
            max_results,
        ) {
            Ok(analysis) if analysis.citations.is_empty() => {
                self.record_grounding(&[]);
                let mut output = format!(
                    "{}\n\n(no matching passages in the active project's ingested sources)",
                    retrieval_line(&analysis)
                );
                output.push_str(&unsearchable_sources_note(project_id));
                ToolResult::ok(output)
            }
            Ok(analysis) => {
                let shown = analysis
                    .evidence_set
                    .selected
                    .iter()
                    .map(|item| {
                        EvidenceRecord::from_gr(&item.citation, item.packed_text.as_deref())
                    })
                    .collect::<Vec<_>>();
                let numbers = self.record_grounding(&shown);
                let items = analysis
                    .evidence_set
                    .selected
                    .iter()
                    .zip(numbers)
                    .map(|(item, number)| PackableEvidence {
                        citation: &item.citation,
                        packed_text: item.packed_text.as_deref(),
                        number,
                    })
                    .collect::<Vec<_>>();
                let pack = pack_evidence(
                    &query,
                    "ask",
                    &items,
                    context_window,
                    EvidenceHeader::Compact,
                );
                let mut output = format!(
                    "{}\n\nCitation numbers are stable for this whole run: a passage keeps its [n] across every search of the project's sources. Cite with these exact numbers.\n\n{}",
                    retrieval_line(&analysis),
                    pack.evidence
                );
                if !pack.omitted_reasons.is_empty() {
                    output.push_str("\n\nOmitted evidence:\n");
                    output.push_str(
                        &pack
                            .omitted_reasons
                            .iter()
                            .map(|reason| format!("- {reason}"))
                            .collect::<Vec<_>>()
                            .join("\n"),
                    );
                }
                ToolResult::ok(output)
            }
            Err(error) => ToolResult::error(format!("GR book search failed: {error}")),
        }
    }
}

fn retrieval_line(analysis: &gr::GrAnalysis) -> String {
    let retrievers = analysis
        .evidence_set
        .candidates
        .iter()
        .map(|candidate| retriever_label(&candidate.retriever))
        .collect::<BTreeSet<_>>();
    if retrievers.is_empty() {
        "Retrieval used: no ranked retriever produced a candidate.".to_string()
    } else {
        format!(
            "Retrieval used: {}.",
            retrievers.into_iter().collect::<Vec<_>>().join(", ")
        )
    }
}

fn retriever_label(retriever: &str) -> String {
    match retriever {
        "fts5_bm25" => "SQLite FTS5/BM25".to_string(),
        "lexical" => "local lexical scoring".to_string(),
        "dense:glasswork-local-lexical-v1" => {
            "local hash dense retrieval (glasswork-local-lexical-v1)".to_string()
        }
        "dense:text-embedding-3-small" => {
            "cloud dense retrieval (OpenAI text-embedding-3-small)".to_string()
        }
        value if value.starts_with("dense:") => {
            format!("dense retrieval ({})", value.trim_start_matches("dense:"))
        }
        value => value.replace('_', " "),
    }
}

/// When retrieval finds nothing, say which sources exist but are not
/// searchable. A source stuck in "indexing" or "failed" must read as "your
/// file is here but not ready" (with the failure reason when there is one),
/// never as "nothing was uploaded" — that misread is exactly how a user's
/// fresh upload gets denied by a confident agent.
fn unsearchable_sources_note(project_id: &str) -> String {
    let Ok(sources) = crate::storage::gr::list_sources(project_id) else {
        return String::new();
    };
    // Retrieval requires status "indexed" AND non-empty extracted text, so
    // an indexed source with empty content is just as invisible as a failed
    // one — report both.
    let pending: Vec<String> = sources
        .iter()
        .filter(|source| source.status != "indexed" || source.content.trim().is_empty())
        .take(10)
        .map(|source| {
            let status = if source.status == "indexed" {
                "indexed, but no searchable text was extracted"
            } else {
                source.status.as_str()
            };
            let detail = source.summary.trim();
            if detail.is_empty() {
                format!("- {} — status: {}", source.title, status)
            } else {
                format!("- {} — status: {} ({detail})", source.title, status)
            }
        })
        .collect();
    if pending.is_empty() {
        return String::new();
    }
    format!(
        "\n\nSources in this project that exist but are not searchable yet:\n{}\n\nTell the user about these — including any failure reason and how to fix it. Do not claim these files were never uploaded.",
        pending.join("\n")
    )
}

pub struct UpdateGrBookSourcesTool {
    ctx: Arc<GrBookContext>,
    /// True only for the inspect facade's list/status delegation.
    reads_allowed: bool,
}

impl UpdateGrBookSourcesTool {
    pub fn new(ctx: Arc<GrBookContext>) -> Self {
        Self {
            ctx,
            reads_allowed: false,
        }
    }

    /// The inspect facade's handle: list/status permitted (the registered
    /// `gr_sources` tool redirects reads to inspect).
    pub fn for_facade_reads(ctx: Arc<GrBookContext>) -> Self {
        Self {
            ctx,
            reads_allowed: true,
        }
    }
}

#[async_trait]
impl Tool for UpdateGrBookSourcesTool {
    fn name(&self) -> &str {
        "gr_sources"
    }

    fn description(&self) -> &str {
        "Add or remove the active project's ingested Grounded Research sources. Add only \
         sources the user explicitly asked for. Remove takes the exact source id of ONE \
         source and deletes its derived index data too; source list/status are read \
         through inspect (target \"sources\")."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["add", "remove"],
                    "description": "add queues ingestion of a user-requested source; remove deletes exactly one source by its exact id (read ids via inspect target \"sources\")."
                },
                "source_type": {
                    "type": "string",
                    "enum": ["text", "url", "file", "folder", "cloud"],
                    "description": "Source kind for add operations."
                },
                "value": {
                    "type": "string",
                    "description": "Text body, URL, file path, or folder path for add operations; the exact source id for remove (one source per call — inspect target \"sources\" lists ids)."
                },
                "title": {
                    "type": "string",
                    "description": "Optional title for add operations."
                },
                "account_id": {
                    "type": "string",
                    "description": "Cloud connector account id for source_type='cloud'."
                },
                "item_id": {
                    "type": "string",
                    "description": "Cloud connector item id for source_type='cloud'."
                },
                "mime_type": {
                    "type": "string",
                    "description": "Optional mime type hint for cloud imports."
                },
                "limit": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 100,
                    "description": "Optional limit for status listing."
                }
            },
            "required": ["action"]
        })
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Write
    }

    fn intent(&self, input: &serde_json::Value) -> ToolIntent {
        let resource = match input.get("action").and_then(|value| value.as_str()) {
            Some(action) if action.trim().eq_ignore_ascii_case("remove") => {
                ToolResourceIntent::RemoveGroundedSource {
                    source_id: input
                        .get("value")
                        .and_then(|value| value.as_str())
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                        .map(str::to_string),
                }
            }
            _ => ToolResourceIntent::None,
        };
        // A file or folder source is read from disk: declare it, so a path
        // outside the run's roots asks first like any other read.
        let operation = match input.get("source_type").and_then(|value| value.as_str()) {
            Some("file") => Some(FileOperation::Read),
            Some("folder") => Some(FileOperation::List),
            _ => None,
        };
        let adds = input
            .get("action")
            .and_then(|value| value.as_str())
            .is_some_and(|action| action.trim().eq_ignore_ascii_case("add"));
        let intent = ToolIntent::new(ToolCategory::Write).with_resource(resource);
        match operation.filter(|_| adds) {
            Some(operation) => intent.touching_arg(input, "value", operation),
            None => intent,
        }
    }

    fn side_effects(&self) -> &str {
        "Adds, removes, or inspects the active project's ingested sources. Add operations are gated by the project source policy and queue background ingestion jobs. Remove deletes exactly one source, addressed by its exact source id, along with all of its derived index data."
    }

    async fn execute(&self, input: serde_json::Value) -> ToolResult {
        let project_id = match self.ctx.require_project_id() {
            Ok(project_id) => project_id.to_string(),
            Err(error) => return error,
        };
        let action = match input.get("action").and_then(|value| value.as_str()) {
            Some("add" | "remove" | "list" | "status") => input
                .get("action")
                .and_then(|value| value.as_str())
                .unwrap(),
            _ => return ToolResult::error("action must be add or remove"),
        };
        if matches!(action, "list" | "status") && !self.reads_allowed {
            return ToolResult::error(
                "Source list/status are reads — use inspect with target \"sources\" \
                 (request \"status\" for ingestion jobs).",
            );
        }

        match action {
            "list" => match gr::list_sources(&project_id) {
                Ok(sources) => ToolResult::ok(serde_json::json!({
                    "projectId": project_id,
                    "count": sources.len(),
                    "sources": sources.into_iter().map(|source| serde_json::json!({
                        "id": source.id,
                        "title": source.title,
                        "sourceType": source.source_type,
                        "locator": source.locator,
                        "status": source.status,
                        "updatedAt": source.updated_at.to_rfc3339(),
                    })).collect::<Vec<_>>()
                })),
                Err(error) => ToolResult::error(format!("Could not list sources: {error}. Source state is unavailable; do not guess source ids or add duplicates. Report the storage failure if inspection remains unavailable.")),
            },
            "status" => {
                let limit = input
                    .get("limit")
                    .and_then(|value| value.as_u64())
                    .map(|value| value.clamp(1, 100) as usize)
                    .unwrap_or(20);
                let jobs = gr_ingestion_jobs::list_recent(Some(&project_id), limit);
                let sources = gr::list_sources(&project_id);
                match (jobs, sources) {
                    (Ok(jobs), Ok(sources)) => ToolResult::ok(serde_json::json!({
                        "projectId": project_id,
                        "sourceCount": sources.len(),
                        "jobs": jobs.into_iter().map(|job| serde_json::json!({
                            "jobId": job.job_id,
                            "status": job.status,
                            "progress": job.progress,
                            "message": job.message,
                            "sourceId": job.event.source_id,
                            "sourceTitle": job.event.source_title,
                            "updatedAt": job.updated_at,
                        })).collect::<Vec<_>>()
                    })),
                    (Err(error), _) => {
                        ToolResult::error(format!("Could not list ingestion jobs: {error}"))
                    }
                    (_, Err(error)) => {
                        ToolResult::error(format!("Could not list sources: {error}. Source state is unavailable; do not guess source ids or add duplicates. Report the storage failure if inspection remains unavailable."))
                    }
                }
            }
            "remove" => {
                let selector = match input.get("value").and_then(|value| value.as_str()) {
                    Some(value) if !value.trim().is_empty() => value.trim(),
                    _ => {
                        return ToolResult::error(
                            "remove requires a non-empty 'value' with the exact source id",
                        )
                    }
                };
                // Security path: this tool runs without user approval
                // (TrustPolicy::Auto), deletion cascades chunks, embeddings,
                // blocks, summaries, and materialized files, and re-adding
                // means a full re-ingest under a new id — so agent-driven
                // removal only accepts the exact id of a single source.
                // Title/locator matching would let a short selector wipe most
                // of a corpus in one call.
                let sources = match gr::list_sources(&project_id) {
                    Ok(sources) => sources,
                    Err(error) => {
                        return ToolResult::error(format!("Could not list sources: {error}. Source state is unavailable; do not guess source ids or add duplicates. Report the storage failure if inspection remains unavailable."))
                    }
                };
                let Some(target) = sources.iter().find(|source| source.id == selector) else {
                    return ToolResult::error(remove_selector_error(selector, &sources));
                };
                match gr::delete_source(&project_id, &target.id) {
                    Ok(true) => ToolResult::ok(serde_json::json!({
                        "projectId": project_id,
                        "removedCount": 1,
                        "removed": [serde_json::json!({
                            "id": target.id,
                            "title": target.title,
                            "locator": target.locator,
                            "sourceType": target.source_type,
                        })],
                    })),
                    Ok(false) => {
                        ToolResult::error(format!("Source '{selector}' was already removed."))
                    }
                    Err(error) => ToolResult::error(format!("Could not remove source: {error}. Inspect target sources to confirm whether this source still exists before retrying removal; do not remove a different source.")),
                }
            }
            "add" => {
                let source_type = match input.get("source_type").and_then(|value| value.as_str()) {
                    Some(source_type) => source_type,
                    None => return ToolResult::error("add requires 'source_type'"),
                };
                // Per-project source policy gate — the same validator every
                // ingestion surface uses. Security path: it refuses before
                // any job is queued and fails CLOSED when the policy cannot
                // be loaded. list/status/remove stay ungated.
                let policy_kind = if source_type == "folder" {
                    "file"
                } else {
                    source_type
                };
                let locator = input.get("value").and_then(|value| value.as_str());
                if let Err(refusal) = crate::gr::source_policy::validate_source_policy_strict(
                    &project_id,
                    policy_kind,
                    locator,
                ) {
                    return ToolResult::error(refusal);
                }
                // The run's web policy refuses a private address before a
                // job is queued; the job's fetch re-checks redirects and
                // what the name resolves to.
                if source_type == "url" {
                    if let Err(refusal) = self
                        .ctx
                        .web_access
                        .ensure_url_allowed(locator.unwrap_or_default(), "Source URL add")
                    {
                        return ToolResult::error(refusal);
                    }
                }
                let Some(app) = self.ctx.app.clone() else {
                    return ToolResult::error(
                        "GR book ingestion is unavailable in this context because the app handle was not provided.",
                    );
                };
                let mut request = match build_ingest_request(&project_id, source_type, &input) {
                    Ok(request) => request,
                    Err(error) => return ToolResult::error(error),
                };
                request.agent_web_access = Some(self.ctx.web_access.clone());
                request.local_embeddings_only=self.ctx.embedding_policy==EmbeddingPolicy::LocalOnly;
                match start_ingestion(app, request).await {
                    Ok(job_id) => ToolResult::ok(serde_json::json!({
                        "projectId": project_id,
                        "jobId": job_id,
                        "status": "queued",
                        "sourceType": source_type,
                        "next": "Do not stop with this import status. Check source status, then search the project's sources (search with scope \"corpus\") and answer from indexed evidence. If the new source is not ready yet, answer from currently indexed evidence and say what is not covered.",
                    })),
                    Err(error) => {
                        ToolResult::error(format!("Could not queue source ingestion: {error}. Inspect target sources before retrying: its status may show ingestion is already queued. If the source is absent, correct the reported cause before adding it again."))
                    }
                }
            }
            _ => unreachable!("validated above"),
        }
    }

    fn outcome(&self, input: &serde_json::Value, result: &ToolResult) -> ToolOutcome {
        let is_add = input
            .get("action")
            .and_then(|value| value.as_str())
            .is_some_and(|action| action.trim().eq_ignore_ascii_case("add"));
        if !is_add {
            return ToolOutcome::default();
        }
        let Some(job_id) = result
            .output
            .as_deref()
            .and_then(|output| serde_json::from_str::<serde_json::Value>(output).ok())
            .and_then(|output| {
                output
                    .get("jobId")
                    .and_then(|value| value.as_str())
                    .map(str::to_string)
            })
        else {
            return ToolOutcome::default();
        };
        ToolOutcome {
            effects: vec![ToolEffect::GroundedSourceQueued { job_id }],
            ..ToolOutcome::default()
        }
    }
}

fn build_ingest_request(
    project_id: &str,
    source_type: &str,
    input: &serde_json::Value,
) -> Result<GrIngestRequest, String> {
    let title = input
        .get("title")
        .and_then(|value| value.as_str())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let value = input
        .get("value")
        .and_then(|value| value.as_str())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());

    let mut request = GrIngestRequest {
        local_embeddings_only: false,
        project_id: project_id.to_string(),
        kind: source_type.to_string(),
        title,
        text: None,
        url: None,
        path: None,
        folder_path: None,
        file_limit: None,
        account_id: input
            .get("account_id")
            .and_then(|value| value.as_str())
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty()),
        item_id: input
            .get("item_id")
            .and_then(|value| value.as_str())
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty()),
        mime_type: input
            .get("mime_type")
            .and_then(|value| value.as_str())
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty()),
        // `execute` sets the run's policy; this only shapes the request.
        agent_web_access: None,
    };

    // The gate resolves a relative path against the project folder and the
    // ingestion job against the app's own, so only an absolute one names the
    // same file to both.
    if matches!(source_type, "file" | "folder") {
        if let Some(path) = value.as_deref() {
            if !std::path::Path::new(path).is_absolute() {
                return Err(format!(
                    "{source_type} sources require an absolute path in 'value', not '{path}'."
                ));
            }
        }
    }

    match source_type {
        "text" => {
            request.kind = "text".to_string();
            request.text = Some(value.ok_or_else(|| "text sources require 'value'".to_string())?);
        }
        "url" => {
            request.kind = "url".to_string();
            request.url = Some(value.ok_or_else(|| "url sources require 'value'".to_string())?);
        }
        "file" => {
            request.kind = "file".to_string();
            let path = value.ok_or_else(|| "file sources require 'value'".to_string())?;
            // No human picked this file, so unlike the dialog upload path
            // there is no implicit approval. The ingested copy lands where
            // file tools can read it, which is exactly how a sensitive file
            // would otherwise be exfiltrated into the project corpus: the
            // blocklist refuses here in every mode, and the gate asks
            // before a path outside the run's roots (the tool declares it,
            // `intent`).
            let decision = crate::security::sandbox::FileSandbox::new().check_path(
                std::path::Path::new(&path),
                crate::security::sandbox::FileOperation::Read,
            );
            if decision == crate::security::sandbox::AccessDecision::Denied {
                return Err(format!(
                    "'{path}' looks like a protected or secret-like file; it cannot be added as a source by the agent. Ask the user to add it from the Sources sidebar if it is genuinely safe."
                ));
            }
            request.path = Some(path);
        }
        "folder" => {
            request.kind = "folder".to_string();
            request.folder_path =
                Some(value.ok_or_else(|| "folder sources require 'value'".to_string())?);
        }
        "cloud" => {
            request.kind = "cloud".to_string();
            if request.account_id.is_none() || request.item_id.is_none() {
                return Err("cloud sources require both 'account_id' and 'item_id'".to_string());
            }
        }
        other => {
            return Err(format!(
                "Unsupported source_type '{other}'. Use text|url|file|folder|cloud."
            ));
        }
    }

    Ok(request)
}

fn remove_selector_error(selector: &str, sources: &[gr::GrSource]) -> String {
    let selector_lower = selector.to_ascii_lowercase();
    let candidates = sources
        .iter()
        .filter(|source| {
            source.title.to_ascii_lowercase().contains(&selector_lower)
                || source
                    .locator
                    .to_ascii_lowercase()
                    .contains(&selector_lower)
        })
        .take(5)
        .map(|source| format!("{} ({})", source.id, source.title))
        .collect::<Vec<_>>();
    let base = format!(
        "No source has id '{selector}'. remove deletes a single source by its exact id; use action 'list' to look up the id."
    );
    if candidates.is_empty() {
        base
    } else {
        format!("{base} Near matches: {}.", candidates.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::db::init_with_connection;
    use rusqlite::Connection;
    use std::sync::Once;

    static INIT: Once = Once::new();

    fn init_test_db() {
        INIT.call_once(|| {
            let conn = Connection::open_in_memory().expect("open in-memory db");
            let _ = init_with_connection(conn);
        });
    }

    fn make_ctx(project_id: &str) -> Arc<GrBookContext> {
        init_test_db();
        Arc::new(GrBookContext::new(Some(project_id.to_string())))
    }

    #[test]
    fn local_sources_need_an_absolute_path() {
        for source_type in ["file", "folder"] {
            let input = serde_json::json!({ "value": "notes/plan.md" });
            let error = build_ingest_request("project", source_type, &input).unwrap_err();
            assert!(error.contains("absolute path"), "{error}");
        }
    }

    #[test]
    fn source_tool_publishes_typed_remove_intent_and_add_effect() {
        let tool = UpdateGrBookSourcesTool::new(make_ctx("typed-source-project"));
        assert_eq!(
            tool.intent(&serde_json::json!({
                "action": "remove",
                "value": "source-1",
            }))
            .resource,
            ToolResourceIntent::RemoveGroundedSource {
                source_id: Some("source-1".to_string()),
            }
        );

        let outcome = tool.outcome(
            &serde_json::json!({ "action": "add" }),
            &ToolResult::ok(serde_json::json!({ "jobId": "job-1" })),
        );
        assert_eq!(
            outcome.effects,
            vec![ToolEffect::GroundedSourceQueued {
                job_id: "job-1".to_string(),
            }]
        );
    }

    fn seed_project(project_id: &str, name: &str) {
        init_test_db();
        let now = chrono::Utc::now();
        crate::storage::projects::save_project(&crate::storage::projects::Project {
            id: project_id.to_string(),
            name: name.to_string(),
            working_directory: std::env::temp_dir().to_string_lossy().to_string(),
            additional_directories: vec![],
            git_remote_url: None,
            pinned: false,
            sort_order: 0,
            collapsed: false,
            permission_level: "full_access".to_string(),
            project_type: "gr".to_string(),
            created_at: now,
            last_activity_at: now,
        })
        .expect("save project");
    }

    fn seed(project_id: &str, title: &str, locator: &str, content: &str) -> String {
        let source_type = if locator.ends_with(".pdf") {
            "pdf"
        } else {
            "note"
        };
        let source = gr::create_source(project_id, source_type, title, locator, content);
        gr::save_source(&source).expect("save source");
        source.id
    }

    #[tokio::test]
    async fn query_returns_relevant_chunks_in_order() {
        let project_id = format!("project-{}", uuid::Uuid::new_v4());
        seed_project(&project_id, "GR book test");
        seed(
            &project_id,
            "Balance sheet",
            "balance_sheet.pdf",
            "accounts receivable 12345 q4 2025",
        );
        seed(
            &project_id,
            "Income statement",
            "income_stmt.pdf",
            "revenue from operations was 999",
        );
        seed(
            &project_id,
            "Notes",
            "notes.md",
            "the dog jumped over the fence",
        );

        let tool = QueryGrBookTool::new(make_ctx(&project_id));
        let result = tool
            .execute(serde_json::json!({ "query": "accounts receivable q4 2025" }))
            .await;
        assert!(result.success, "got: {:?}", result.error);
        let out = result.output.unwrap();
        let bs_pos = out.find("accounts receivable 12345").unwrap();
        let dog_pos = out.find("dog jumped").unwrap_or(usize::MAX);
        assert!(bs_pos < dog_pos);
        assert!(out.contains("Balance sheet"));
    }

    #[tokio::test]
    async fn query_records_retrieval_in_the_grounding_ledger() {
        let project_id = format!("project-{}", uuid::Uuid::new_v4());
        seed_project(&project_id, "GR book ledger test");
        seed(
            &project_id,
            "Balance sheet",
            "balance_sheet.pdf",
            "accounts receivable 12345 q4 2025",
        );

        let ledger = Arc::new(Mutex::new(GroundingLedger::default()));
        let ctx =
            Arc::new(GrBookContext::new(Some(project_id.clone())).with_grounding(ledger.clone()));
        let tool = QueryGrBookTool::new(ctx);

        let result = tool
            .execute(serde_json::json!({ "query": "accounts receivable q4 2025" }))
            .await;
        assert!(result.success, "got: {:?}", result.error);

        let ledger = ledger.lock();
        assert_eq!(ledger.grounded_query_calls, 1);
        assert!(ledger.citation_count() >= 1);
    }

    #[tokio::test]
    async fn zero_hit_query_still_counts_as_a_retrieval_call() {
        let project_id = format!("project-{}", uuid::Uuid::new_v4());
        seed_project(&project_id, "GR book empty ledger test");

        let ledger = Arc::new(Mutex::new(GroundingLedger::default()));
        let ctx =
            Arc::new(GrBookContext::new(Some(project_id.clone())).with_grounding(ledger.clone()));
        let tool = QueryGrBookTool::new(ctx);

        let result = tool
            .execute(serde_json::json!({ "query": "nothing matches this" }))
            .await;
        assert!(result.success, "got: {:?}", result.error);

        let ledger = ledger.lock();
        assert_eq!(ledger.grounded_query_calls, 1);
        assert_eq!(ledger.citation_count(), 0);
    }

    #[tokio::test]
    async fn query_output_keeps_numbered_title_location_headers() {
        // "[i] title — location" is a contract: the grounding ledger and
        // study artifacts parse citations from this exact header shape.
        let project_id = format!("project-{}", uuid::Uuid::new_v4());
        seed_project(&project_id, "GR book header test");
        seed(
            &project_id,
            "Balance sheet",
            "balance_sheet.pdf",
            "accounts receivable 12345 q4 2025",
        );

        let tool = QueryGrBookTool::new(make_ctx(&project_id));
        let result = tool
            .execute(serde_json::json!({ "query": "accounts receivable q4 2025" }))
            .await;
        assert!(result.success, "got: {:?}", result.error);
        let out = result.output.unwrap();
        assert!(
            out.contains("[1] Balance sheet — balance_sheet.pdf"),
            "got: {out}"
        );
    }

    #[tokio::test]
    async fn query_max_results_caps_retrieval_not_just_display() {
        let project_id = format!("project-{}", uuid::Uuid::new_v4());
        seed_project(&project_id, "GR book limit test");
        seed(&project_id, "Alpha deck", "alpha.pdf", "shared padel text");
        seed(&project_id, "Beta deck", "beta.pdf", "shared padel text");

        let tool = QueryGrBookTool::new(make_ctx(&project_id));
        let result = tool
            .execute(serde_json::json!({ "query": "shared padel text", "max_results": 1 }))
            .await;
        assert!(result.success, "got: {:?}", result.error);
        let out = result.output.unwrap();
        assert!(out.contains("[1] "));
        assert!(!out.contains("[2]"), "got: {out}");
    }

    #[tokio::test]
    async fn query_default_result_count_adapts_to_context_window() {
        init_test_db();
        let project_id = format!("project-{}", uuid::Uuid::new_v4());
        seed_project(&project_id, "GR book adaptive test");
        for index in 0..6 {
            seed(
                &project_id,
                &format!("Manual {index}"),
                &format!("manual_{index}.md"),
                &format!("padel refund policy details number {index}"),
            );
        }

        // Small window: adaptive default of 5 passages, no recap block.
        let small_ctx = Arc::new(
            GrBookContext::new(Some(project_id.clone())).with_context_window(Some(16_000)),
        );
        let result = QueryGrBookTool::new(small_ctx)
            .execute(serde_json::json!({ "query": "padel refund policy" }))
            .await;
        assert!(result.success, "got: {:?}", result.error);
        let out = result.output.unwrap();
        assert!(out.contains("[5] "), "got: {out}");
        assert!(!out.contains("[6]"), "got: {out}");

        // Long-context window: adaptive default of 12 covers all six.
        let large_ctx = Arc::new(
            GrBookContext::new(Some(project_id.clone())).with_context_window(Some(300_000)),
        );
        let result = QueryGrBookTool::new(large_ctx)
            .execute(serde_json::json!({ "query": "padel refund policy" }))
            .await;
        assert!(result.success, "got: {:?}", result.error);
        let out = result.output.unwrap();
        assert!(out.contains("[6] "), "got: {out}");
    }

    #[tokio::test]
    async fn query_source_filters_apply() {
        let project_id = format!("project-{}", uuid::Uuid::new_v4());
        seed_project(&project_id, "GR book filter test");
        seed(&project_id, "Alpha deck", "alpha.pdf", "shared text");
        seed(&project_id, "Beta deck", "beta.pdf", "shared text");

        let tool = QueryGrBookTool::new(make_ctx(&project_id));
        let result = tool
            .execute(serde_json::json!({
                "query": "shared text",
                "source_filters": ["alpha.pdf"]
            }))
            .await;
        assert!(result.success);
        let out = result.output.unwrap();
        assert!(out.contains("Alpha deck"));
        assert!(!out.contains("Beta deck"));
    }

    #[tokio::test]
    async fn update_remove_deletes_single_source_by_exact_id() {
        let project_id = format!("project-{}", uuid::Uuid::new_v4());
        seed_project(&project_id, "GR book remove test");
        let alpha_id = seed(&project_id, "Alpha 1", "alpha.pdf", "first alpha chunk");
        seed(&project_id, "Alpha 2", "alpha.pdf", "second alpha chunk");
        seed(&project_id, "Beta", "beta.pdf", "beta chunk");

        let tool = UpdateGrBookSourcesTool::new(make_ctx(&project_id));
        let result = tool
            .execute(serde_json::json!({
                "action": "remove",
                "value": alpha_id
            }))
            .await;
        assert!(result.success, "got: {:?}", result.error);
        let payload: serde_json::Value =
            serde_json::from_str(&result.output.expect("tool output")).expect("valid json");
        assert_eq!(payload["removedCount"].as_u64(), Some(1));
        assert_eq!(
            payload["removed"][0]["id"].as_str(),
            Some(alpha_id.as_str())
        );

        let remaining = gr::list_sources(&project_id).expect("list remaining");
        assert_eq!(remaining.len(), 2);
        assert!(remaining.iter().all(|source| source.id != alpha_id));
    }

    #[tokio::test]
    async fn update_remove_rejects_fuzzy_selectors_and_lists_candidates() {
        let project_id = format!("project-{}", uuid::Uuid::new_v4());
        seed_project(&project_id, "GR book fuzzy remove test");
        let alpha_id = seed(&project_id, "Alpha 1", "alpha.pdf", "first alpha chunk");
        seed(&project_id, "Beta", "beta.pdf", "beta chunk");

        let tool = UpdateGrBookSourcesTool::new(make_ctx(&project_id));
        for selector in ["alpha.pdf", "Alpha 1", "alph"] {
            let result = tool
                .execute(serde_json::json!({ "action": "remove", "value": selector }))
                .await;
            assert!(!result.success, "'{selector}' should not delete anything");
            let error = result.error.expect("error message");
            assert!(error.contains(&alpha_id), "got: {error}");
            assert!(error.contains("Alpha 1"), "got: {error}");
            assert!(!error.contains("Beta"), "got: {error}");
        }

        let remaining = gr::list_sources(&project_id).expect("list remaining");
        assert_eq!(remaining.len(), 2);
    }

    fn save_policy_with(project_id: &str, mutate: impl FnOnce(&mut gr::GrSourcePolicy)) {
        let mut policy = gr::default_source_policy(project_id);
        mutate(&mut policy);
        gr::save_source_policy(&policy).expect("save source policy");
    }

    #[tokio::test]
    async fn update_add_refuses_url_when_policy_disables_web_access() {
        let project_id = format!("project-{}", uuid::Uuid::new_v4());
        seed_project(&project_id, "GR book policy web test");
        save_policy_with(&project_id, |policy| {
            policy.web_access = "off".to_string();
        });

        let tool = UpdateGrBookSourcesTool::new(make_ctx(&project_id));
        let result = tool
            .execute(serde_json::json!({
                "action": "add",
                "source_type": "url",
                "value": "https://example.com/report"
            }))
            .await;
        assert!(!result.success);
        let error = result.error.expect("refusal message");
        assert!(
            error.contains("disabled by this project source policy"),
            "got: {error}"
        );
    }

    /// POL-02: an agent-added URL source is an agent fetch. The open-web
    /// source policy admits every domain, so the run's web policy is what
    /// keeps the cloud metadata address out of the corpus.
    #[tokio::test]
    async fn update_add_refuses_a_private_address_url_before_queueing() {
        let project_id = format!("project-{}", uuid::Uuid::new_v4());
        seed_project(&project_id, "GR book private URL test");
        save_policy_with(&project_id, |policy| {
            policy.web_access = "any_domain".to_string();
        });

        let tool = UpdateGrBookSourcesTool::new(make_ctx(&project_id));
        let result = tool
            .execute(serde_json::json!({
                "action": "add",
                "source_type": "url",
                "value": "http://169.254.169.254/latest/meta-data/"
            }))
            .await;
        assert!(!result.success);
        let error = result.error.expect("refusal message");
        assert!(error.contains("is a link-local address"), "got: {error}");
    }

    #[tokio::test]
    async fn update_add_refuses_pasted_text_when_policy_disables_it() {
        let project_id = format!("project-{}", uuid::Uuid::new_v4());
        seed_project(&project_id, "GR book policy text test");
        save_policy_with(&project_id, |policy| {
            policy.allow_pasted_text = false;
        });

        let tool = UpdateGrBookSourcesTool::new(make_ctx(&project_id));
        let result = tool
            .execute(serde_json::json!({
                "action": "add",
                "source_type": "text",
                "value": "pasted body"
            }))
            .await;
        assert!(!result.success);
        let error = result.error.expect("refusal message");
        assert!(
            error.contains("Pasted text sources are disabled"),
            "got: {error}"
        );
    }

    #[tokio::test]
    async fn update_add_refuses_local_files_when_policy_disables_them() {
        let project_id = format!("project-{}", uuid::Uuid::new_v4());
        seed_project(&project_id, "GR book policy file test");
        save_policy_with(&project_id, |policy| {
            policy.allow_local_files = false;
        });

        let tool = UpdateGrBookSourcesTool::new(make_ctx(&project_id));
        for source_type in ["file", "folder"] {
            let result = tool
                .execute(serde_json::json!({
                    "action": "add",
                    "source_type": source_type,
                    "value": "/tmp/mock-source"
                }))
                .await;
            assert!(!result.success, "{source_type} add should be refused");
            let error = result.error.expect("refusal message");
            assert!(
                error.contains("Local file and folder sources are disabled"),
                "got: {error}"
            );
        }
    }

    #[tokio::test]
    async fn update_add_policy_gate_runs_before_ingestion_wiring() {
        // Default policy allows pasted text, so the add passes the gate and
        // fails on the missing app handle instead — proving gate ordering.
        let project_id = format!("project-{}", uuid::Uuid::new_v4());
        seed_project(&project_id, "GR book policy order test");

        let tool = UpdateGrBookSourcesTool::new(make_ctx(&project_id));
        let result = tool
            .execute(serde_json::json!({
                "action": "add",
                "source_type": "text",
                "value": "pasted body"
            }))
            .await;
        assert!(!result.success);
        let error = result.error.expect("error message");
        assert!(
            error.contains("app handle was not provided"),
            "got: {error}"
        );
    }

    #[tokio::test]
    async fn update_remove_stays_ungated_by_source_policy() {
        let project_id = format!("project-{}", uuid::Uuid::new_v4());
        seed_project(&project_id, "GR book ungated remove test");
        let note_id = seed(&project_id, "Note", "note.txt", "hello");
        save_policy_with(&project_id, |policy| {
            policy.allow_pasted_text = false;
            policy.allow_local_files = false;
            policy.web_access = "off".to_string();
        });

        let tool = UpdateGrBookSourcesTool::new(make_ctx(&project_id));
        let result = tool
            .execute(serde_json::json!({ "action": "remove", "value": note_id }))
            .await;
        assert!(result.success, "got: {:?}", result.error);
    }

    #[tokio::test]
    async fn update_list_reports_sources() {
        let project_id = format!("project-{}", uuid::Uuid::new_v4());
        seed_project(&project_id, "GR book list test");
        seed(&project_id, "Memo", "memo.txt", "hello");

        let tool = UpdateGrBookSourcesTool::for_facade_reads(make_ctx(&project_id));
        let result = tool.execute(serde_json::json!({ "action": "list" })).await;
        assert!(result.success);
        let payload: serde_json::Value =
            serde_json::from_str(&result.output.expect("tool output")).expect("valid json");
        assert_eq!(payload["count"].as_u64(), Some(1));
    }
}
