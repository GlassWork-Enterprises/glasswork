//! Embedding providers and routing for the Grounded Research semantic index.
//!
//! Index-time model resolution: `GR_EMBEDDING_MODEL` env override (legacy
//! `KNOWLEDGE_EMBEDDING_MODEL` still honored) → explicit
//! `gr.embedding_model` picker selection → legacy `gr.cloud_embeddings`
//! boolean. The cloud choice calls OpenAI with the user's own key from
//! Settings, Models; curated local choices (`ollama:…` / `local:…` embedder
//! tags) use the real local embedding runtime in
//! `crate::llm::local_embeddings`; the hash embedder stays the offline last
//! resort. Text for an id with a local prefix (`ollama:`, `local:`,
//! `native:`) never reaches the cloud chain: an id the local runtime cannot
//! serve resolves to the hash model, and `embed_texts` refuses one that was
//! stored before its tag left the catalog.
//!
//! Embedding never blocks ingestion: it runs as an async post-ingest task,
//! resumable per model in batches of 48. When the chosen embedder cannot run
//! the task emits a "skipped" (no OpenAI key) or "failed" event and falls
//! back to the hash model, and query-time resolution picks whichever indexed
//! model has the best coverage (fail-open for retrieval quality; fail-closed
//! for the local-prefix privacy rule above). Query text reaches the cloud
//! only while the user's index model is a cloud model: after a switch to an
//! on-device embedder, queries skip the cloud vectors still in the index.

use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use tauri::{AppHandle, Emitter, Manager};

use crate::llm::local_embeddings;
use crate::llm::native_embeddings::{self, EmbedRole, NativeEmbeddingManager};
use crate::storage::gr::{self, GrChunk};
use crate::storage::gr_local_embed::{self, LOCAL_EMBEDDING_MODEL};
use crate::storage::keychain;
use crate::storage::settings as settings_store;

#[cfg(all(test, target_os = "macos", target_arch = "aarch64"))]
#[path = "native_embedding_smoke.rs"]
mod native_embedding_smoke;

/// Projects with a refresh pass running, each with whether another pass
/// was asked for meanwhile. A pass reads the missing chunks once, so chunks
/// committed while it runs need the pass after it.
static EMBED_REFRESHING: Lazy<Mutex<HashMap<String, bool>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

/// Claim the project's refresh. `false` means a pass is already running and
/// has been told to run again when it ends.
fn begin_embedding_refresh(project_id: &str) -> bool {
    let mut refreshing = EMBED_REFRESHING.lock();
    match refreshing.get_mut(project_id) {
        Some(again) => {
            *again = true;
            false
        }
        None => {
            refreshing.insert(project_id.to_string(), false);
            true
        }
    }
}

/// End one pass. `true` means another was asked for while it ran: the claim
/// is kept and the caller runs again. Otherwise the claim is released.
fn finish_embedding_refresh_pass(project_id: &str) -> bool {
    let mut refreshing = EMBED_REFRESHING.lock();
    match refreshing.get_mut(project_id) {
        Some(again) if *again => {
            *again = false;
            true
        }
        _ => {
            refreshing.remove(project_id);
            false
        }
    }
}
const CLOUD_OPENAI_EMBEDDING_CHOICE: &str = "cloud:text-embedding-3-small";
const LOCAL_HASH_EMBEDDING_CHOICE: &str = "local:hash";
pub(crate) const DEFAULT_CLOUD_EMBEDDING_MODEL: &str = "text-embedding-3-small";
/// Model-id prefixes that promise on-device embedding. `cloudEmbeddingsEnabledForEmbedder` in
/// `src/lib/grEmbedders.ts` repeats this list (PREFIX LOCK below).
const LOCAL_EMBEDDING_PREFIXES: [&str; 3] = ["ollama:", "local:", "native:"];

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GrEmbeddingStatus {
    pub project_id: String,
    pub model: String,
    pub embedded_chunks: usize,
    pub total_chunks: usize,
    pub refreshed_chunks: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GrEmbeddingEvent {
    pub project_id: String,
    pub status: String,
    pub message: String,
    pub model: String,
    pub embedded_chunks: usize,
    pub total_chunks: usize,
    pub refreshed_chunks: usize,
}

/// What the `skipped` event tells a user whose index wants OpenAI
/// embeddings but who has saved no OpenAI key.
const OPENAI_KEY_MISSING_MESSAGE: &str = "Semantic indexing with OpenAI embeddings needs an OpenAI API key under Settings > Models. Choose a local embedder to keep source text on this device.";

/// Why an embedding call did not return vectors. A missing OpenAI key is the
/// one cause the user fixes by adding a key, so it is its own variant; every
/// other cause (a rejected or revoked key, quota, the network, a local
/// runtime) keeps the provider's own words so the user sees what happened.
#[derive(Debug, PartialEq, Eq)]
enum EmbedError {
    OpenAiKeyMissing,
    SpendingBlocked,
    Failed(String),
}

impl From<String> for EmbedError {
    fn from(detail: String) -> Self {
        Self::Failed(detail)
    }
}

impl std::fmt::Display for EmbedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OpenAiKeyMissing => f.write_str(OPENAI_KEY_MISSING_MESSAGE),
            Self::SpendingBlocked => f.write_str("Embedding request skipped: this allowance supports only verified in-process native/hash embedding routes. Cloud tariffs and Ollama daemon forwarding are not bounded. Native/hash and lexical retrieval remain available."),
            Self::Failed(detail) => f.write_str(detail),
        }
    }
}

/// The `gr:embedding` status a refresh error is reported with.
fn refresh_error_status(error: &EmbedError) -> &'static str {
    match error {
        EmbedError::OpenAiKeyMissing | EmbedError::SpendingBlocked => "skipped",
        EmbedError::Failed(_) => "failed",
    }
}

/// Bounded tasks cannot dispatch an unpriced cloud embedding request.
/// This request-local policy never changes the user's configured embedder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum EmbeddingPolicy {
    #[default]
    Configured,
    LocalOnly,
}
fn check_embedding_policy(policy: EmbeddingPolicy, model: &str) -> Result<(), EmbedError> {
    if policy == EmbeddingPolicy::LocalOnly
        && !matches!(
            embed_route(model),
            Ok(EmbedRoute::Hash | EmbedRoute::Native(_))
        )
    {
        // An Ollama URL can name a remote host, and even a loopback daemon
        // can forward cloud models. A local-looking label proves no tariff.
        return Err(EmbedError::SpendingBlocked);
    }
    Ok(())
}

/// Kick off the async post-ingest embedding refresh for a project. Deduped
/// per project so overlapping ingestion jobs share one refresh pass.
pub(crate) fn queue_embedding_refresh_with_policy(
    app: AppHandle,
    project_id: String,
    policy: EmbeddingPolicy,
) {
    if project_id.trim().is_empty() {
        return;
    }
    if !begin_embedding_refresh(&project_id) {
        return;
    }

    tauri::async_runtime::spawn(async move {
        loop {
            run_embedding_refresh_pass(&app, &project_id, policy).await;
            if !finish_embedding_refresh_pass(&project_id) {
                break;
            }
        }
    });
}

async fn run_embedding_refresh_pass(app: &AppHandle, project_id: &str, policy: EmbeddingPolicy) {
    {
        let project_id = project_id.to_string();
        let model = index_embedding_model(app).await;
        let initial =
            embedding_status_for_project(&project_id, &model).unwrap_or(GrEmbeddingStatus {
                project_id: project_id.clone(),
                model: model.clone(),
                embedded_chunks: 0,
                total_chunks: 0,
                refreshed_chunks: 0,
            });
        emit_embedding(app, "running", "Updating semantic index.", initial);

        match refresh_embeddings_for_project(app, &project_id, policy).await {
            Ok(status) => {
                let message = if status.total_chunks == 0 {
                    "No chunks to index yet.".to_string()
                } else if status.refreshed_chunks == 0 {
                    "Semantic index already up to date.".to_string()
                } else {
                    format!(
                        "Semantic index updated for {} new chunk{}.",
                        status.refreshed_chunks,
                        if status.refreshed_chunks == 1 {
                            ""
                        } else {
                            "s"
                        }
                    )
                };
                emit_embedding(app, "completed", &message, status);
            }
            Err(error) => {
                let status = embedding_status_for_project(&project_id, &model).unwrap_or(
                    GrEmbeddingStatus {
                        project_id: project_id.clone(),
                        model: model.clone(),
                        embedded_chunks: 0,
                        total_chunks: 0,
                        refreshed_chunks: 0,
                    },
                );
                emit_embedding(
                    app,
                    refresh_error_status(&error),
                    &error.to_string(),
                    status,
                );
                // The chosen embedder is down or unconfigured; keep retrieval
                // working from local hash coverage. Never blocks ingestion.
                if model != LOCAL_EMBEDDING_MODEL {
                    match refresh_embeddings_with_model(
                        app,
                        &project_id,
                        LOCAL_EMBEDDING_MODEL,
                        policy,
                    )
                    .await
                    {
                        Ok(status) => emit_embedding(
                            app,
                            "completed",
                            "Local fallback index updated.",
                            status,
                        ),
                        Err(error) => tracing::warn!(
                            "Failed to refresh local fallback embeddings for {project_id}: {error}"
                        ),
                    }
                }
            }
        }
    }
}

fn emit_embedding(
    app: &AppHandle,
    status: &str,
    message: &str,
    embedding_status: GrEmbeddingStatus,
) {
    let _ = app.emit(
        "gr:embedding",
        GrEmbeddingEvent {
            project_id: embedding_status.project_id,
            status: status.to_string(),
            message: message.to_string(),
            model: embedding_status.model,
            embedded_chunks: embedding_status.embedded_chunks,
            total_chunks: embedding_status.total_chunks,
            refreshed_chunks: embedding_status.refreshed_chunks,
        },
    );
}

/// The model ingestion indexes toward, resolved fresh on every refresh so a
/// settings change applies without a restart.
async fn index_embedding_model(app: &AppHandle) -> String {
    // Unreadable settings index on-device, as a fresh install does.
    let gr = settings_store::get_settings(app)
        .await
        .map(|settings| settings.gr)
        .unwrap_or_default();
    resolve_index_model(
        // New name first; the old KNOWLEDGE_* name stays as a fallback so
        // existing environments keep working.
        std::env::var("GR_EMBEDDING_MODEL")
            .or_else(|_| std::env::var("KNOWLEDGE_EMBEDDING_MODEL"))
            .ok()
            .as_deref(),
        gr.embedding_model.as_deref(),
        gr.cloud_embeddings,
    )
}

/// Pure router so tests stay network- and env-free.
fn resolve_index_model(
    env_override: Option<&str>,
    selected_embedding: Option<&str>,
    cloud_embeddings: bool,
) -> String {
    // The env override takes the picker's normalization, so an uncurated
    // local id cannot slip past it to the cloud.
    if let Some(model) = env_override.and_then(resolve_selected_embedding_model) {
        return model;
    }
    if let Some(model) = selected_embedding.and_then(resolve_selected_embedding_model) {
        return model;
    }
    if cloud_embeddings {
        DEFAULT_CLOUD_EMBEDDING_MODEL.to_string()
    } else {
        LOCAL_EMBEDDING_MODEL.to_string()
    }
}

fn resolve_selected_embedding_model(value: &str) -> Option<String> {
    let selected = value.trim();
    if selected.is_empty() {
        return None;
    }
    match selected {
        CLOUD_OPENAI_EMBEDDING_CHOICE
        | "openai:text-embedding-3-small"
        | DEFAULT_CLOUD_EMBEDDING_MODEL => Some(DEFAULT_CLOUD_EMBEDDING_MODEL.to_string()),
        LOCAL_HASH_EMBEDDING_CHOICE | LOCAL_EMBEDDING_MODEL => {
            Some(LOCAL_EMBEDDING_MODEL.to_string())
        }
        other => {
            if let Some(model) = native_embeddings::resolve_model(other) {
                return Some(model.stored_model_id.clone());
            }
            // Curated local embedders (the GR picker offers them as
            // `ollama:<tag>`) resolve to their catalog-owned stored id;
            // the embed path below routes that id to the local runtime.
            if let Some(model) = local_embeddings::resolve_local_embedding_model_id(other) {
                return Some(model.to_string());
            }
            // Unknown local choices — planned embedders from a pre-release
            // settings file, an uncurated Ollama tag, a tag since dropped
            // from the catalog — keep retrieval working on the hash
            // fallback instead of routing to the cloud.
            if is_local_embedding_id(other) {
                return Some(LOCAL_EMBEDDING_MODEL.to_string());
            }
            Some(other.to_string())
        }
    }
}

fn is_local_embedding_id(model: &str) -> bool {
    let model = model.trim_start().to_ascii_lowercase();
    LOCAL_EMBEDDING_PREFIXES
        .iter()
        .any(|prefix| model.starts_with(prefix))
}

/// Where `embed_texts` sends a model id. Pure so tests can prove the
/// local-prefix privacy rule without a network.
#[derive(Debug, PartialEq, Eq)]
enum EmbedRoute {
    Hash,
    Local(&'static str),
    Native(&'static str),
    Cloud,
}

fn embed_route(model: &str) -> Result<EmbedRoute, String> {
    if model == LOCAL_EMBEDDING_MODEL {
        return Ok(EmbedRoute::Hash);
    }
    if let Some(model) = native_embeddings::resolve_model(model) {
        return Ok(EmbedRoute::Native(&model.id));
    }
    if let Some(tag) = local_embeddings::resolve_local_embedding_tag(model) {
        return Ok(EmbedRoute::Local(tag));
    }
    // A local id the runtime cannot serve fails closed; the callers fall
    // back to the hash model.
    if is_local_embedding_id(model) {
        return Err(format!(
            "Local embedder {model} is not available in this build. Its text stays on this device."
        ));
    }
    Ok(EmbedRoute::Cloud)
}

/// Where embedding with `model` sends text: `on-device` (the hash or a
/// native embedder), `ollama` (a curated local embedder) or `openai`.
#[cfg(test)]
fn eval_destination(model: &str) -> Result<&'static str, String> {
    match embed_route(model)? {
        EmbedRoute::Hash | EmbedRoute::Native(_) => Ok("on-device"),
        EmbedRoute::Local(_) => Ok("ollama"),
        EmbedRoute::Cloud => Ok("openai"),
    }
}

/// Where indexing a project sends its chunk text under these Grounded
/// Research settings, with no environment override. The POL-03 trap
/// (`p0_safety::inference_scope`) audits it against a run's provider, as it
/// does `query_destinations_for_eval`.
#[cfg(test)]
pub(crate) fn index_destination_for_eval(
    embedding_model: Option<&str>,
    cloud_embeddings: bool,
) -> Result<&'static str, String> {
    eval_destination(&resolve_index_model(
        None,
        embedding_model,
        cloud_embeddings,
    ))
}

/// Where a retrieval query's text may go under these settings, in a project
/// holding vectors from the `indexed` models (best-covered first): one
/// `destination/model` per model `query_embedding_if_indexed` may try, or
/// `on-device/lexical` when none is left and the query answers lexically.
#[cfg(test)]
pub(crate) fn query_destinations_for_eval(
    indexed: &[&str],
    embedding_model: Option<&str>,
    cloud_embeddings: bool,
) -> Vec<String> {
    let indexed = indexed
        .iter()
        .map(|model| model.to_string())
        .collect::<Vec<_>>();
    let index_model = resolve_index_model(None, embedding_model, cloud_embeddings);
    let models = query_embedding_models(&indexed, &index_model);
    if models.is_empty() {
        return vec!["on-device/lexical".to_string()];
    }
    models
        .iter()
        .map(|model| match eval_destination(model) {
            Ok(destination) => format!("{destination}/{model}"),
            Err(error) => format!("error: {error}"),
        })
        .collect()
}

async fn refresh_embeddings_for_project(
    app: &AppHandle,
    project_id: &str,
    policy: EmbeddingPolicy,
) -> Result<GrEmbeddingStatus, EmbedError> {
    let model = index_embedding_model(app).await;
    let status = refresh_embeddings_with_model(app, project_id, &model, policy).await?;
    if status.total_chunks > 0 && status.embedded_chunks == status.total_chunks {
        // Prune superseded models only at 100% coverage of the active model;
        // earlier pruning would delete the coverage query-time fallback uses.
        // The hash model always survives as the offline fallback.
        if let Err(error) =
            gr::prune_chunk_embeddings_except(project_id, &[model.as_str(), LOCAL_EMBEDDING_MODEL])
        {
            tracing::warn!("Failed to prune superseded embeddings for {project_id}: {error}");
        }
    }
    Ok(status)
}

async fn refresh_embeddings_with_model(
    app: &AppHandle,
    project_id: &str,
    model: &str,
    policy: EmbeddingPolicy,
) -> Result<GrEmbeddingStatus, EmbedError> {
    let missing_chunks = gr::list_chunks_missing_embeddings(project_id, model)
        .map_err(|e| format!("Failed to inspect Grounded Research chunks: {e}"))?;
    let mut refreshed_chunks = 0;

    for batch in missing_chunks.chunks(48) {
        let inputs = batch.iter().map(chunk_embedding_input).collect::<Vec<_>>();
        let vectors = embed_texts(app, model, EmbedRole::Document, &inputs, policy).await?;
        let embeddings = batch
            .iter()
            .zip(vectors)
            .map(|(chunk, vector)| (chunk.id.clone(), vector))
            .collect::<Vec<_>>();
        gr::save_chunk_embeddings(project_id, model, &embeddings)
            .map_err(|e| format!("Failed to save Grounded Research embeddings: {e}"))?;
        refreshed_chunks += embeddings.len();
    }

    let status = embedding_status_for_project(project_id, model)?;
    Ok(GrEmbeddingStatus {
        refreshed_chunks,
        ..status
    })
}

fn embedding_status_for_project(
    project_id: &str,
    model: &str,
) -> Result<GrEmbeddingStatus, String> {
    let (embedded_chunks, total_chunks) = gr::embedding_status(project_id, model)
        .map_err(|e| format!("Failed to read semantic index status: {e}"))?;
    Ok(GrEmbeddingStatus {
        project_id: project_id.to_string(),
        model: model.to_string(),
        embedded_chunks,
        total_chunks,
        refreshed_chunks: 0,
    })
}

pub(crate) fn chunk_embedding_input(chunk: &GrChunk) -> String {
    format!(
        "Title: {}\nLocation: {}\n\n{}",
        chunk.title, chunk.locator, chunk.content
    )
}

/// Upper bound on how long retrieval waits for an in-flight post-ingest
/// embedding refresh. A freshly imported source is invisible to the dense
/// ranker until its chunks embed; a short bounded wait trades a moment of
/// latency for first-query retrieval quality instead of a silent
/// lexical-only fallback.
const EMBED_REFRESH_WAIT: std::time::Duration = std::time::Duration::from_secs(10);
const EMBED_REFRESH_POLL: std::time::Duration = std::time::Duration::from_millis(100);

/// Whether `model` has vectors for fewer chunks than the project holds.
fn index_is_stale(project_id: &str, model: &str) -> bool {
    gr::embedding_status(project_id, model).is_ok_and(|(embedded, total)| embedded < total)
}

async fn wait_for_inflight_embedding_refresh(project_id: &str) {
    let deadline = std::time::Instant::now() + EMBED_REFRESH_WAIT;
    while EMBED_REFRESHING.lock().contains_key(project_id) {
        if std::time::Instant::now() >= deadline {
            return;
        }
        tokio::time::sleep(EMBED_REFRESH_POLL).await;
    }
}

fn routes_to_cloud(model: &str) -> bool {
    embed_route(model) == Ok(EmbedRoute::Cloud)
}

/// The indexed models a retrieval query may embed with, best-covered first.
/// Query text goes to the cloud only while the user's index model does: once
/// they pick an on-device embedder, the vectors a cloud model left behind
/// stop answering queries, before re-indexing prunes them.
fn query_embedding_models(indexed: &[String], index_model: &str) -> Vec<String> {
    let cloud_allowed = routes_to_cloud(index_model);
    indexed
        .iter()
        .filter(|model| cloud_allowed || !routes_to_cloud(model))
        .cloned()
        .collect()
}

/// Coverage-based query-time resolution: walk the project's indexed models
/// best-covered first and use the first one we can embed the query with. The
/// hash model always embeds, so a project with any hash coverage never loses
/// dense retrieval when the cloud chain is down. A cloud model is skipped
/// unless the user still indexes with the cloud (`query_embedding_models`).
pub(crate) async fn query_embedding_if_indexed_with_policy(
    app: &AppHandle,
    project_id: &str,
    query: &str,
    policy: EmbeddingPolicy,
) -> Option<(String, Vec<f32>)> {
    let query = query.trim();
    if query.is_empty() {
        return None;
    }
    wait_for_inflight_embedding_refresh(project_id).await;
    let indexed = gr::indexed_embedding_models(project_id).ok()?;
    let models = query_embedding_models(&indexed, &index_embedding_model(app).await)
        .into_iter()
        .filter(|model| check_embedding_policy(policy, model).is_ok())
        .collect::<Vec<_>>();
    if models.is_empty() {
        // Older projects and interrupted post-ingest jobs can have chunks but
        // no vector coverage; a project only a cloud model indexed has none
        // the user's on-device choice allows. Answer this turn lexically, and
        // repair the semantic index in the background for the next query
        // (full coverage prunes the cloud vectors).
        let (_, total_chunks) = gr::embedding_status(project_id, LOCAL_EMBEDDING_MODEL).ok()?;
        if total_chunks > 0 {
            queue_embedding_refresh_with_policy(app.clone(), project_id.to_string(), policy);
        }
        return None;
    }
    // Chunks written with no refresh after them (a file synced into a
    // project that already has vectors, or a pass that failed) leave the
    // index model's coverage short. This query answers from what exists;
    // the repair is for the next one.
    if index_is_stale(project_id, &index_embedding_model(app).await) {
        queue_embedding_refresh_with_policy(app.clone(), project_id.to_string(), policy);
    }
    for model in models {
        if let Ok(mut vectors) =
            embed_texts(app, &model, EmbedRole::Query, &[query.to_string()], policy).await
        {
            if let Some(vector) = vectors.pop() {
                return Some((model, vector));
            }
        }
    }
    None
}

async fn embed_texts(
    app: &AppHandle,
    model: &str,
    role: EmbedRole,
    inputs: &[String],
    policy: EmbeddingPolicy,
) -> Result<Vec<Vec<f32>>, EmbedError> {
    if inputs.is_empty() {
        return Ok(Vec::new());
    }
    check_embedding_policy(policy, model)?;
    match embed_route(model)? {
        EmbedRoute::Hash => return Ok(gr_local_embed::embed_texts(inputs)),
        EmbedRoute::Native(id) => {
            let manager = app.try_state::<NativeEmbeddingManager>().ok_or_else(|| {
                "Native embeddings are unavailable in this build. Text stays on this device."
                    .to_string()
            })?;
            return manager
                .embed_texts(id, role, inputs)
                .await
                .map_err(|error| error.to_string().into());
        }
        // Real local embeddings: curated Ollama tags go to the local runtime.
        // Failures propagate so the callers can fall back to the hash model.
        EmbedRoute::Local(tag) => {
            let client = local_embeddings::shared_client().map_err(|error| error.to_string())?;
            return client
                .embed_texts(tag, inputs)
                .await
                .map_err(|error| error.to_string().into());
        }
        // The launch has no GlassWork account, so the cloud route is OpenAI
        // with the user's own key and nothing goes to the account service.
        EmbedRoute::Cloud => {}
    }

    let stored_key = keychain::get_api_key("openai")
        .map_err(|e| format!("Could not read the OpenAI API key: {e}"))?;
    let api_key = require_openai_key(stored_key)?;
    Ok(embed_texts_openai_with_key(&api_key, model, inputs).await?)
}

/// Only an absent key is `OpenAiKeyMissing`; a key that is present goes to
/// OpenAI, and anything OpenAI says about it is a `Failed` in its own words.
fn require_openai_key(stored: Option<String>) -> Result<String, EmbedError> {
    stored
        .filter(|key| !key.trim().is_empty())
        .ok_or(EmbedError::OpenAiKeyMissing)
}

/// Also drives the live retrieval eval suite (`storage::gr_eval`),
/// which supplies its own key so `cargo test -- --ignored` runs outside the
/// app.
pub(crate) async fn embed_texts_openai_with_key(
    api_key: &str,
    model: &str,
    inputs: &[String],
) -> Result<Vec<Vec<f32>>, String> {
    let body = json!({
        "model": model,
        "input": inputs,
    });

    let response = reqwest::Client::new()
        .post("https://api.openai.com/v1/embeddings")
        .bearer_auth(api_key)
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Embedding request failed: {e}"))?;
    let status = response.status();
    let value: Value = response
        .json()
        .await
        .map_err(|e| format!("Could not read embedding response: {e}"))?;

    if !status.is_success() {
        let detail = value
            .get("error")
            .and_then(|error| error.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("OpenAI rejected the embedding request.");
        return Err(format!("Semantic indexing failed: {detail}"));
    }

    parse_openai_embedding_response(&value, inputs.len())
}

fn parse_openai_embedding_response(
    value: &Value,
    expected_inputs: usize,
) -> Result<Vec<Vec<f32>>, String> {
    let data = value
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(|| "Embedding response did not include data.".to_string())?;
    let mut indexed = Vec::new();
    for item in data {
        let index = item
            .get("index")
            .and_then(Value::as_u64)
            .ok_or_else(|| "Embedding response is missing an index.".to_string())?
            as usize;
        let vector = item
            .get("embedding")
            .and_then(Value::as_array)
            .ok_or_else(|| "Embedding response is missing a vector.".to_string())?
            .iter()
            .filter_map(|value| value.as_f64().map(|number| number as f32))
            .collect::<Vec<_>>();
        if vector.is_empty() {
            return Err("Embedding response included an empty vector.".to_string());
        }
        indexed.push((index, vector));
    }
    indexed.sort_by_key(|(index, _)| *index);
    if indexed.len() != expected_inputs {
        return Err("Embedding response count did not match the request.".to_string());
    }
    Ok(indexed.into_iter().map(|(_, vector)| vector).collect())
}

#[cfg(test)]
mod tests {
    #[test]
    fn bounded_tasks_refuse_cloud_before_key_resolution_and_preserve_local_routes() {
        assert_eq!(
            super::check_embedding_policy(
                super::EmbeddingPolicy::LocalOnly,
                super::DEFAULT_CLOUD_EMBEDDING_MODEL
            ),
            Err(super::EmbedError::SpendingBlocked)
        );
        assert!(super::check_embedding_policy(
            super::EmbeddingPolicy::Configured,
            super::DEFAULT_CLOUD_EMBEDDING_MODEL
        )
        .is_ok());
        assert!(super::check_embedding_policy(
            super::EmbeddingPolicy::LocalOnly,
            super::LOCAL_EMBEDDING_MODEL
        )
        .is_ok());
        assert_eq!(
            super::refresh_error_status(&super::EmbedError::SpendingBlocked),
            "skipped"
        );
    }

    #[test]
    fn bounded_embedding_routes_do_not_trust_ollama_labels() {
        for model in [
            "ollama:nomic-embed-text",
            "ollama:model:cloud",
            "cloud:text-embedding-3-small",
        ] {
            assert_eq!(
                super::check_embedding_policy(super::EmbeddingPolicy::LocalOnly, model),
                Err(super::EmbedError::SpendingBlocked)
            );
            assert!(
                super::check_embedding_policy(super::EmbeddingPolicy::Configured, model).is_ok()
            );
        }
    }

    use super::*;

    #[test]
    fn shipped_document_envelope_keeps_title_location_v1_bytes() {
        let chunk = GrChunk {
            title: "Café\nPlan".into(),
            locator: "file:///plan.md#page=2".into(),
            content: "Evidence\nwith a second line.".into(),
            ..Default::default()
        };
        assert_eq!(
            chunk_embedding_input(&chunk),
            "Title: Café\nPlan\nLocation: file:///plan.md#page=2\n\nEvidence\nwith a second line."
        );
        let catalog: Value = serde_json::from_str(include_str!(
            "../../../src/catalog/local-model-catalog.v1.json"
        ))
        .unwrap();
        for entry in catalog["embeddingModels"].as_array().unwrap() {
            if entry["runtime"] == "native" {
                assert_eq!(entry["inputFormatVersion"], "gr-title-location-v1");
            }
        }
    }

    /// Chunks committed while a pass runs are embedded by the pass after
    /// it: a request during a pass is remembered, not dropped.
    #[test]
    fn a_refresh_asked_for_during_a_pass_runs_after_it() {
        let project = "refresh-gate-project";
        assert!(begin_embedding_refresh(project));
        assert!(!begin_embedding_refresh(project), "one pass at a time");
        assert!(!begin_embedding_refresh(project));
        assert!(
            finish_embedding_refresh_pass(project),
            "asked for again while running"
        );
        assert!(
            EMBED_REFRESHING.lock().contains_key(project),
            "the claim is kept across the second pass"
        );
        assert!(
            !finish_embedding_refresh_pass(project),
            "nothing asked for during the second pass"
        );
        assert!(!EMBED_REFRESHING.lock().contains_key(project));
        assert!(begin_embedding_refresh(project), "free to start again");
        assert!(!finish_embedding_refresh_pass(project));
    }

    #[test]
    fn env_override_beats_the_setting() {
        assert_eq!(
            resolve_index_model(Some("ollama:nomic-embed-text"), None, true),
            "ollama:nomic-embed-text"
        );
        assert_eq!(
            resolve_index_model(
                Some("ollama:nomic-embed-text"),
                Some(LOCAL_HASH_EMBEDDING_CHOICE),
                false
            ),
            "ollama:nomic-embed-text"
        );
    }

    #[test]
    fn cloud_embeddings_on_defaults_to_the_cloud_model() {
        assert_eq!(
            resolve_index_model(None, None, true),
            DEFAULT_CLOUD_EMBEDDING_MODEL
        );
    }

    #[test]
    fn fresh_install_settings_index_on_device() {
        let fresh = settings_store::GrSettings::default();
        assert_eq!(
            resolve_index_model(
                None,
                fresh.embedding_model.as_deref(),
                fresh.cloud_embeddings
            ),
            LOCAL_EMBEDDING_MODEL
        );
    }

    #[test]
    fn cloud_embeddings_off_falls_back_to_the_hash_model() {
        assert_eq!(
            resolve_index_model(None, None, false),
            LOCAL_EMBEDDING_MODEL
        );
    }

    #[test]
    fn selected_embedding_model_beats_legacy_cloud_boolean() {
        assert_eq!(
            resolve_index_model(None, Some(CLOUD_OPENAI_EMBEDDING_CHOICE), false),
            DEFAULT_CLOUD_EMBEDDING_MODEL
        );
        assert_eq!(
            resolve_index_model(None, Some(LOCAL_HASH_EMBEDDING_CHOICE), true),
            LOCAL_EMBEDDING_MODEL
        );
        // The legacy planned alias now upgrades to the real local tag
        // instead of the hash fallback.
        assert_eq!(
            resolve_index_model(None, Some("local:embeddinggemma-300m-qat-q4"), true),
            "ollama:embeddinggemma:300m"
        );
    }

    #[test]
    fn curated_local_embedders_resolve_to_ollama_tags() {
        for choice in [
            "ollama:nomic-embed-text",
            "local:nomic-embed-text",
            "nomic-embed-text",
            "ollama:qwen3-embedding:0.6b",
        ] {
            let resolved = resolve_index_model(None, Some(choice), true);
            assert!(
                local_embeddings::resolve_local_embedding_tag(&resolved).is_some(),
                "{choice} should route to the local runtime, got {resolved}"
            );
        }
    }

    #[test]
    fn native_choices_resolve_to_one_locked_local_space() {
        for model in native_embeddings::models() {
            for choice in [&model.id, &model.choice_value, &model.stored_model_id] {
                assert_eq!(
                    resolve_index_model(None, Some(choice), true),
                    model.stored_model_id
                );
                assert_eq!(embed_route(choice), Ok(EmbedRoute::Native(&model.id)));
                assert!(local_embeddings::resolve_local_embedding_tag(choice).is_none());
            }
        }
    }

    #[test]
    fn unknown_local_choices_still_fall_back_to_hash() {
        for choice in [
            "local:some-future-embedder",
            // Options the picker used to offer and no longer lists.
            "local:qwen-small",
            "local:mistral-small",
        ] {
            assert_eq!(
                resolve_index_model(None, Some(choice), true),
                LOCAL_EMBEDDING_MODEL,
                "{choice} should stay on the hash fallback"
            );
        }
    }

    #[test]
    fn uncurated_local_ids_never_resolve_to_a_cloud_route() {
        for choice in [
            "ollama:mxbai-embed-large",
            "ollama:tag-dropped-from-catalog:1b",
            "local:some-future-embedder",
            "native:embeddinggemma-2",
            "Ollama:mxbai-embed-large",
        ] {
            for resolved in [
                resolve_index_model(Some(choice), None, true),
                resolve_index_model(None, Some(choice), true),
            ] {
                assert_eq!(
                    resolved, LOCAL_EMBEDDING_MODEL,
                    "{choice} should fall back to hash"
                );
                assert_eq!(embed_route(&resolved), Ok(EmbedRoute::Hash));
            }
        }
    }

    #[test]
    fn stored_local_ids_the_runtime_cannot_serve_are_refused() {
        // The query path replays every stored model id through
        // `embed_texts`, including one whose tag has left the catalog.
        for stored in [
            "ollama:removed-tag",
            "local:removed-tag",
            "native:planned-embedder",
            "OLLAMA:removed-tag",
        ] {
            assert!(
                embed_route(stored).is_err(),
                "{stored} must not reach the cloud"
            );
        }
        assert_eq!(embed_route(LOCAL_EMBEDDING_MODEL), Ok(EmbedRoute::Hash));
        assert_eq!(
            embed_route("ollama:nomic-embed-text"),
            Ok(EmbedRoute::Local("nomic-embed-text"))
        );
        assert_eq!(
            embed_route(DEFAULT_CLOUD_EMBEDDING_MODEL),
            Ok(EmbedRoute::Cloud)
        );
    }

    #[test]
    fn queries_stay_on_device_after_the_user_leaves_openai() {
        let openai = DEFAULT_CLOUD_EMBEDDING_MODEL.to_string();
        let hash = LOCAL_EMBEDDING_MODEL.to_string();
        let native = &native_embeddings::models()[0].choice_value;
        for choice in [
            LOCAL_HASH_EMBEDDING_CHOICE,
            "ollama:nomic-embed-text",
            native,
        ] {
            let index_model = resolve_index_model(None, Some(choice), true);
            // Only OpenAI vectors: no dense model, so the query answers
            // lexically. With partial hash coverage the hash model answers,
            // although OpenAI is better covered.
            for (indexed, expected) in [
                (vec![openai.clone()], vec![]),
                (vec![openai.clone(), hash.clone()], vec![hash.clone()]),
            ] {
                let models = query_embedding_models(&indexed, &index_model);
                assert_eq!(models, expected, "{choice} with {indexed:?}");
                assert!(models
                    .iter()
                    .all(|model| embed_route(model) != Ok(EmbedRoute::Cloud)));
            }
        }
        // Still on OpenAI: the query walks every indexed model.
        let index_model = resolve_index_model(None, Some(CLOUD_OPENAI_EMBEDDING_CHOICE), false);
        let indexed = vec![openai, hash];
        assert_eq!(query_embedding_models(&indexed, &index_model), indexed);
    }

    #[test]
    fn only_an_absent_openai_key_is_reported_as_missing() {
        assert_eq!(require_openai_key(None), Err(EmbedError::OpenAiKeyMissing));
        assert_eq!(
            require_openai_key(Some("  ".into())),
            Err(EmbedError::OpenAiKeyMissing)
        );
        assert_eq!(
            require_openai_key(Some("sk-test".into())),
            Ok("sk-test".into())
        );
        assert_eq!(
            refresh_error_status(&EmbedError::OpenAiKeyMissing),
            "skipped"
        );
        assert_eq!(
            EmbedError::OpenAiKeyMissing.to_string(),
            OPENAI_KEY_MISSING_MESSAGE
        );
    }

    #[test]
    fn a_saved_key_openai_rejects_reports_openais_words_not_a_missing_key() {
        // What `embed_texts_openai_with_key` returns when OpenAI refuses a
        // key that is saved: it must not tell the user to add one.
        let detail = "Semantic indexing failed: Incorrect API key provided: sk-bad.";
        let rejected = EmbedError::from(detail.to_string());
        assert_eq!(rejected, EmbedError::Failed(detail.to_string()));
        assert_eq!(refresh_error_status(&rejected), "failed");
        assert_eq!(rejected.to_string(), detail);
    }

    /// PREFIX LOCK: the picker's cloud flag treats the same prefixes as local.
    #[test]
    fn frontend_local_prefixes_match_the_backend() {
        let source = include_str!("../../../src/lib/grEmbedders.ts");
        let line = source
            .lines()
            .find(|line| line.contains("const LOCAL_EMBEDDER_PREFIXES"))
            .expect("grEmbedders.ts declares LOCAL_EMBEDDER_PREFIXES");
        let listed = line.split('\'').skip(1).step_by(2).collect::<Vec<_>>();
        assert_eq!(listed, LOCAL_EMBEDDING_PREFIXES);
    }

    #[test]
    fn blank_env_override_is_ignored() {
        assert_eq!(
            resolve_index_model(Some("  "), None, true),
            DEFAULT_CLOUD_EMBEDDING_MODEL
        );
        assert_eq!(
            resolve_index_model(Some(""), None, false),
            LOCAL_EMBEDDING_MODEL
        );
    }

    #[test]
    fn openai_response_parses_in_index_order() {
        let value = json!({
            "data": [
                { "index": 1, "embedding": [0.5, 0.5] },
                { "index": 0, "embedding": [1.0, 0.0] },
            ]
        });
        let vectors = parse_openai_embedding_response(&value, 2).expect("parses");
        assert_eq!(vectors, vec![vec![1.0, 0.0], vec![0.5, 0.5]]);
    }

    #[test]
    fn openai_response_rejects_count_mismatch() {
        let value = json!({
            "data": [ { "index": 0, "embedding": [1.0] } ]
        });
        assert!(parse_openai_embedding_response(&value, 2)
            .unwrap_err()
            .contains("did not match"));
    }

    #[test]
    fn openai_response_rejects_missing_data_and_empty_vectors() {
        assert!(parse_openai_embedding_response(&json!({}), 1)
            .unwrap_err()
            .contains("did not include data"));
        let empty_vector = json!({ "data": [ { "index": 0, "embedding": [] } ] });
        assert!(parse_openai_embedding_response(&empty_vector, 1)
            .unwrap_err()
            .contains("empty vector"));
    }
}
