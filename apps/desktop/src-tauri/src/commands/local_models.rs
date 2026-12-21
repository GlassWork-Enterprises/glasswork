//! Local-model catalog, runtime status, and downloads.
//!
//! The curated model list is data, not code: it lives in
//! `apps/desktop/src/catalog/local-model-catalog.v1.json` — the single
//! owner also read by the TypeScript fallback catalog and the Grounded
//! Research embedder picker. Every Ollama tag in that file was verified
//! pullable from the Ollama library on 2026-09-19 (sources recorded per
//! entry); do not add a tag without re-verifying it.

use futures::StreamExt;
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, sync::Arc};
use tauri::{AppHandle, Emitter, State};

use crate::llm::local_embeddings;

const OLLAMA_INSTALL_URL: &str = "https://ollama.com/download";
/// Path from this file's directory (`src/commands/`) to the catalog data.
const LOCAL_CATALOG_JSON: &str = include_str!("../../../src/catalog/local-model-catalog.v1.json");
const LOCAL_CATALOG_SCHEMA_VERSION: u32 = 1;
/// Ollama's documented unified-memory floor for the MLX backend, in GB.
const MLX_MIN_UNIFIED_MEMORY_GB: u64 = 32;
/// First Ollama release shipping the Apple Silicon MLX backend.
const MLX_MIN_OLLAMA_VERSION: (u64, u64) = (0, 19);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalHardwareClass {
    Small,
    Balanced,
    High,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalHardwareSnapshot {
    pub os: String,
    pub arch: String,
    pub cpu_threads: usize,
    pub memory_bytes: Option<u64>,
    pub hardware_class: LocalHardwareClass,
    pub supports_managed_sidecar: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalModelRuntime {
    pub id: String,
    pub provider_type: String,
    pub display_name: String,
    pub endpoint: String,
    pub managed_state: String,
    pub supported_platforms: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalModelCatalogEntry {
    pub id: String,
    pub display_name: String,
    pub provider_type: String,
    pub model: String,
    pub runtime_id: String,
    pub role: String,
    pub required_memory_gb: u32,
    pub context_window_tokens: u32,
    pub supports_tools: bool,
    pub supports_vision: bool,
    pub license_name: String,
    pub license_url: String,
    pub recommended_for: Vec<LocalHardwareClass>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalModelCatalog {
    pub object: String,
    pub version: u32,
    pub default_model_id: String,
    pub recommended_model_id: String,
    pub hardware: LocalHardwareSnapshot,
    pub runtime: LocalModelRuntime,
    pub models: Vec<LocalModelCatalogEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalModelRuntimeHealth {
    Ready,
    MissingRuntime,
    MissingRecommendedModel,
    UnsupportedPlatform,
}

/// Honest MLX-backend eligibility report for Apple Silicon Macs.
///
/// Ollama ≥ 0.19 ships an MLX inference backend (preview) that roughly
/// doubles decode throughput on Apple Silicon, enabled with
/// `OLLAMA_USE_MLX=1` in the *server* process's environment. GlassWork
/// does not manage the Ollama server process (yet), so this report can
/// only say whether the backend is *usable* here — never that it is
/// *active*. `env_requested` reflects this process's environment, not the
/// server's.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalMlxBackend {
    pub apple_silicon: bool,
    pub unified_memory_sufficient: bool,
    pub ollama_version: Option<String>,
    pub mlx_capable_version: bool,
    pub env_requested: bool,
    pub supported: bool,
    pub recommendation: String,
}

/// Whether a curated embedder is pulled. Identity plus the answer, nothing
/// else: the picker already has the name, size, dimensions and input limit
/// from the catalog data file.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalEmbeddingModelStatus {
    pub id: String,
    pub installed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalModelRuntimeStatus {
    pub runtime_id: String,
    pub endpoint: String,
    pub reachable: bool,
    pub version: Option<String>,
    pub installed_models: Vec<String>,
    /// The installed models that can chat (`chat_capable_models`): what the
    /// first-run screen offers and may make the default.
    pub chat_models: Vec<String>,
    pub default_model_id: String,
    pub default_available: bool,
    pub recommended_model_id: String,
    pub recommended_available: bool,
    pub health: LocalModelRuntimeHealth,
    pub managed_state: String,
    pub sidecar_bundled: bool,
    pub install_url: String,
    pub mlx: LocalMlxBackend,
    pub embedding_models: Vec<LocalEmbeddingModelStatus>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalModelPullRequest {
    pub model: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalModelPullResponse {
    pub model: String,
    pub completed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalModelPullEvent {
    pub model: String,
    pub status: String,
    pub progress: Option<f64>,
    pub message: String,
    pub digest: Option<String>,
}

#[derive(Default)]
pub struct LocalModelPullState {
    cancelled: parking_lot::Mutex<HashSet<String>>,
}

impl LocalModelPullState {
    pub fn clear(&self, model: &str) {
        self.cancelled.lock().remove(model);
    }

    pub fn cancel(&self, model: &str) {
        self.cancelled.lock().insert(model.to_string());
    }

    pub fn take_cancelled(&self, model: &str) -> bool {
        self.cancelled.lock().remove(model)
    }
}

#[derive(Debug, Deserialize)]
struct OllamaTagsResponse {
    models: Vec<OllamaTagModel>,
}

#[derive(Debug, Deserialize)]
struct OllamaTagModel {
    name: String,
    #[serde(default)]
    model: Option<String>,
}

/// The part of Ollama's `/api/show` answer GlassWork reads. Releases
/// before `capabilities` existed leave it `None`.
#[derive(Debug, Deserialize)]
struct OllamaShowResponse {
    #[serde(default)]
    capabilities: Option<Vec<String>>,
    remote_model: Option<String>,
    remote_host: Option<String>,
}

impl OllamaShowResponse {
    fn provides_local_completion(&self) -> bool {
        ![&self.remote_model, &self.remote_host]
            .into_iter()
            .any(|value| {
                value
                    .as_deref()
                    .is_some_and(|value| !value.trim().is_empty())
            })
            && self.capabilities.as_ref().is_some_and(|capabilities| {
                capabilities
                    .iter()
                    .any(|capability| capability == "completion")
            })
    }
}

#[derive(Debug, Deserialize)]
struct OllamaVersionResponse {
    version: Option<String>,
}

#[derive(Debug, Deserialize)]
struct OllamaPullChunk {
    status: Option<String>,
    digest: Option<String>,
    total: Option<u64>,
    completed: Option<u64>,
    error: Option<String>,
}

/// The bundled catalog data file. Parsed once; a corrupt bundle fails fast
/// at first use rather than serving a half-empty catalog.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LocalCatalogData {
    schema_version: u32,
    default_model_id: String,
    recommended_by_hardware: RecommendedByHardware,
    models: Vec<LocalCatalogModelJson>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecommendedByHardware {
    small: String,
    balanced: String,
    high: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LocalCatalogModelJson {
    id: String,
    display_name: String,
    provider_type: String,
    model: String,
    runtime_id: String,
    role: String,
    required_memory_gb: u32,
    context_window_tokens: u32,
    supports_tools: bool,
    supports_vision: bool,
    license_name: String,
    license_url: String,
    recommended_for: Vec<LocalHardwareClass>,
}

fn local_catalog_data() -> &'static LocalCatalogData {
    static DATA: std::sync::OnceLock<LocalCatalogData> = std::sync::OnceLock::new();
    DATA.get_or_init(|| {
        let data: LocalCatalogData = serde_json::from_str(LOCAL_CATALOG_JSON)
            .expect("bundled local model catalog must be valid");
        assert_eq!(
            data.schema_version, LOCAL_CATALOG_SCHEMA_VERSION,
            "unsupported bundled local model catalog schema"
        );
        assert!(
            !data.models.is_empty(),
            "bundled local model catalog must list at least one model"
        );
        data
    })
}

#[tauri::command]
pub async fn local_model_catalog() -> Result<LocalModelCatalog, String> {
    Ok(build_local_model_catalog())
}

#[tauri::command]
pub async fn local_model_runtime_status() -> Result<LocalModelRuntimeStatus, String> {
    let catalog = build_local_model_catalog();
    // One resolution per call: install status and embedding calls must not
    // be able to disagree about which server they are describing.
    let endpoint = crate::llm::ollama_base_url();
    let client = local_runtime_client(std::time::Duration::from_secs(3))?;
    let installed_models = match fetch_ollama_models(&client, &endpoint).await {
        Ok(models) => models,
        Err(error) => {
            tracing::debug!("Ollama local runtime status check failed: {error}");
            Vec::new()
        }
    };
    let reachable =
        !installed_models.is_empty() || fetch_ollama_version(&client, &endpoint).await.is_ok();
    let chat_models = chat_capable_models(&client, &endpoint, &installed_models).await;
    let version = if reachable {
        fetch_ollama_version(&client, &endpoint)
            .await
            .ok()
            .flatten()
    } else {
        None
    };
    let default_model = model_name_for_id(&catalog, &catalog.default_model_id);
    let recommended_model = model_name_for_id(&catalog, &catalog.recommended_model_id);
    let default_available = default_model
        .as_deref()
        .is_some_and(|model| installed_models.iter().any(|installed| installed == model));
    let recommended_available = recommended_model
        .as_deref()
        .is_some_and(|model| installed_models.iter().any(|installed| installed == model));
    let health = if !catalog.hardware.supports_managed_sidecar {
        LocalModelRuntimeHealth::UnsupportedPlatform
    } else if !reachable {
        LocalModelRuntimeHealth::MissingRuntime
    } else if !recommended_available {
        LocalModelRuntimeHealth::MissingRecommendedModel
    } else {
        LocalModelRuntimeHealth::Ready
    };

    Ok(LocalModelRuntimeStatus {
        runtime_id: catalog.runtime.id,
        endpoint,
        reachable,
        version: version.clone(),
        installed_models: installed_models.clone(),
        chat_models,
        default_model_id: catalog.default_model_id,
        default_available,
        recommended_model_id: catalog.recommended_model_id,
        recommended_available,
        health,
        managed_state: "external_or_future_sidecar".to_string(),
        sidecar_bundled: false,
        install_url: OLLAMA_INSTALL_URL.to_string(),
        mlx: mlx_report(&catalog.hardware, version.as_deref(), mlx_env_requested()),
        embedding_models: embedding_model_statuses(&installed_models),
    })
}

/// Whether `OLLAMA_USE_MLX=1` is set in *this* process's environment.
/// This is the honest limit of what GlassWork can observe: the variable
/// must be set in the Ollama *server* process's environment to take
/// effect, which GlassWork does not manage while the runtime is external.
fn mlx_env_requested() -> bool {
    std::env::var("OLLAMA_USE_MLX")
        .map(|value| value.trim() == "1")
        .unwrap_or(false)
}

/// Pure MLX eligibility report so tests stay hardware-free.
fn mlx_report(
    hardware: &LocalHardwareSnapshot,
    ollama_version: Option<&str>,
    env_requested: bool,
) -> LocalMlxBackend {
    let apple_silicon = hardware.os == "macos" && hardware.arch == "aarch64";
    // On Apple Silicon the whole memory pool is unified, so total RAM is
    // the unified-memory figure Ollama's 32 GB floor refers to.
    let unified_memory_sufficient = hardware
        .memory_bytes
        .is_some_and(|bytes| bytes / 1_073_741_824 >= MLX_MIN_UNIFIED_MEMORY_GB);
    let mlx_capable_version = ollama_version_supports_mlx(ollama_version);
    let supported = apple_silicon && unified_memory_sufficient && mlx_capable_version;

    let recommendation = if supported && env_requested {
        "MLX backend requested (OLLAMA_USE_MLX=1 in this process). Note: the \
         variable must be set for the Ollama server process to take effect. \
         Expect roughly 2× faster decode; very long contexts (40K+ tokens) \
         can prefill slowly on MLX."
            .to_string()
    } else if supported {
        "This Mac can use Ollama's MLX backend (roughly 2× faster decode): \
         quit Ollama, then restart it with `OLLAMA_USE_MLX=1 ollama serve`. \
         Preview in Ollama ≥ 0.19 — very long contexts (40K+ tokens) may \
         prefill slowly on MLX."
            .to_string()
    } else if !apple_silicon {
        "The MLX backend is Apple Silicon only; this machine keeps the \
         standard Ollama backend."
            .to_string()
    } else if !unified_memory_sufficient {
        "The MLX backend needs 32 GB+ unified memory; this Mac keeps the \
         standard Ollama backend."
            .to_string()
    } else if ollama_version.is_none() {
        "Start Ollama (≥ 0.19) to check MLX backend eligibility.".to_string()
    } else {
        "Update Ollama to ≥ 0.19 for the Apple Silicon MLX backend.".to_string()
    };

    LocalMlxBackend {
        apple_silicon,
        unified_memory_sufficient,
        ollama_version: ollama_version.map(str::to_string),
        mlx_capable_version,
        env_requested,
        supported,
        recommendation,
    }
}

fn ollama_version_supports_mlx(version: Option<&str>) -> bool {
    let version = match version {
        Some(version) => version.trim(),
        None => return false,
    };
    let mut parts = version.split('.');
    let major: u64 = parts.next().and_then(|part| part.parse().ok()).unwrap_or(0);
    let minor: u64 = parts.next().and_then(|part| part.parse().ok()).unwrap_or(0);
    (major, minor) >= MLX_MIN_OLLAMA_VERSION
}

/// Curated embedding-model availability, for the Grounded Research
/// embedder picker and any other local-embedding consumer.
fn embedding_model_statuses(installed_models: &[String]) -> Vec<LocalEmbeddingModelStatus> {
    local_embeddings::local_embedding_models()
        .iter()
        .map(|model| LocalEmbeddingModelStatus {
            id: model.id.to_string(),
            installed: installed_models.iter().any(|installed| {
                installed == model.ollama_tag
                    || installed.strip_suffix(":latest") == Some(model.ollama_tag)
            }),
        })
        .collect()
}

/// Tags the pull command accepts: curated chat models plus curated
/// embedding models (the Grounded Research picker needs to pull an
/// embedder with progress, not just chat models).
fn is_pullable_model(model: &str) -> bool {
    local_catalog_entries()
        .iter()
        .any(|entry| entry.model == model)
        || local_embeddings::local_embedding_models()
            .iter()
            .any(|embedder| embedder.ollama_tag == model)
}

#[tauri::command]
pub async fn local_model_pull(
    app: AppHandle,
    state: State<'_, Arc<LocalModelPullState>>,
    request: LocalModelPullRequest,
) -> Result<LocalModelPullResponse, String> {
    let model = request.model.trim();
    if model.is_empty() {
        return Err("Model is required.".to_string());
    }
    if !is_pullable_model(model) {
        return Err(format!("Unsupported local model: {model}"));
    }
    state.clear(model);

    emit_pull_event(
        &app,
        model,
        "running",
        None,
        "Starting local model download.",
        None,
    );

    let client = local_runtime_client(std::time::Duration::from_secs(60 * 60))?;
    let response = client
        .post(format!("{}/api/pull", crate::llm::ollama_base_url()))
        .json(&serde_json::json!({ "name": model, "stream": true }))
        .send()
        .await
        .map_err(|error| format!("Connect to Ollama: {error}"))?;
    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        emit_pull_event(
            &app,
            model,
            "failed",
            None,
            "Ollama rejected the model download.",
            None,
        );
        return Err(format!("Ollama pull failed with {status}: {body}"));
    }

    let mut buffer = String::new();
    let mut stream = response.bytes_stream();
    loop {
        if state.take_cancelled(model) {
            emit_pull_event(
                &app,
                model,
                "cancelled",
                None,
                "Local model download stopped.",
                None,
            );
            return Err("Local model download stopped.".to_string());
        }

        tokio::select! {
            chunk = stream.next() => {
                let Some(chunk) = chunk else {
                    break;
                };
                let bytes = chunk.map_err(|error| format!("Read Ollama pull stream: {error}"))?;
                buffer.push_str(&String::from_utf8_lossy(&bytes));
                while let Some(newline) = buffer.find('\n') {
                    let line = buffer[..newline].trim().to_string();
                    buffer = buffer[newline + 1..].to_string();
                    if !line.is_empty() {
                        handle_pull_line(&app, model, &line)?;
                    }
                }
            }
            _ = tokio::time::sleep(std::time::Duration::from_millis(100)) => {}
        }
    }
    if state.take_cancelled(model) {
        emit_pull_event(
            &app,
            model,
            "cancelled",
            None,
            "Local model download stopped.",
            None,
        );
        return Err("Local model download stopped.".to_string());
    }
    if !buffer.trim().is_empty() {
        handle_pull_line(&app, model, buffer.trim())?;
    }

    emit_pull_event(
        &app,
        model,
        "completed",
        Some(1.0),
        "Local model is ready.",
        None,
    );
    Ok(LocalModelPullResponse {
        model: model.to_string(),
        completed: true,
    })
}

#[tauri::command]
pub async fn local_model_pull_cancel(
    app: AppHandle,
    state: State<'_, Arc<LocalModelPullState>>,
    request: LocalModelPullRequest,
) -> Result<LocalModelPullResponse, String> {
    let model = request.model.trim();
    if model.is_empty() {
        return Err("Model is required.".to_string());
    }
    state.cancel(model);
    emit_pull_event(
        &app,
        model,
        "cancel_requested",
        None,
        "Stopping local model download.",
        None,
    );
    Ok(LocalModelPullResponse {
        model: model.to_string(),
        completed: false,
    })
}

fn build_local_model_catalog() -> LocalModelCatalog {
    let data = local_catalog_data();
    let hardware = hardware_snapshot();
    let recommended_id = match hardware.hardware_class {
        LocalHardwareClass::Small => data.recommended_by_hardware.small.as_str(),
        LocalHardwareClass::Balanced => data.recommended_by_hardware.balanced.as_str(),
        LocalHardwareClass::High => data.recommended_by_hardware.high.as_str(),
    };
    // Contract lock: the data file must recommend a model it actually
    // lists. A typo here used to mean a health check against a model that
    // can never be installed; now it degrades loudly to the default.
    let recommended_model_id = if data.models.iter().any(|model| model.id == recommended_id) {
        recommended_id.to_string()
    } else {
        tracing::warn!(
            "Local model catalog recommends unknown model '{recommended_id}'; falling back to default."
        );
        data.default_model_id.clone()
    };

    LocalModelCatalog {
        object: "glasswork.localModelCatalog".to_string(),
        version: data.schema_version,
        default_model_id: data.default_model_id.clone(),
        recommended_model_id,
        hardware,
        runtime: LocalModelRuntime {
            id: "ollama".to_string(),
            provider_type: "ollama".to_string(),
            display_name: "Ollama".to_string(),
            endpoint: crate::llm::ollama_base_url(),
            managed_state: "external_or_future_sidecar".to_string(),
            supported_platforms: vec![
                "macos".to_string(),
                "windows".to_string(),
                "linux".to_string(),
            ],
        },
        models: local_catalog_entries(),
    }
}

fn model_name_for_id(catalog: &LocalModelCatalog, model_id: &str) -> Option<String> {
    catalog
        .models
        .iter()
        .find(|entry| entry.id == model_id)
        .map(|entry| entry.model.clone())
}

fn local_runtime_client(timeout: std::time::Duration) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(timeout)
        .user_agent(concat!("GlassWork-Desktop/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|error| format!("Build local runtime client: {error}"))
}

async fn fetch_ollama_models(
    client: &reqwest::Client,
    endpoint: &str,
) -> Result<Vec<String>, String> {
    let response = client
        .get(format!("{endpoint}/api/tags"))
        .send()
        .await
        .map_err(|error| format!("Connect to Ollama: {error}"))?;
    if !response.status().is_success() {
        return Err(format!("Ollama tags returned {}", response.status()));
    }
    let parsed: OllamaTagsResponse = response
        .json()
        .await
        .map_err(|error| format!("Parse Ollama tags: {error}"))?;
    let mut models = Vec::new();
    for model in parsed.models {
        if !models.iter().any(|name| name == &model.name) {
            models.push(model.name);
        }
        if let Some(model_name) = model.model {
            if !models.iter().any(|name| name == &model_name) {
                models.push(model_name);
            }
        }
    }
    Ok(models)
}

/// Only proven completion models may be treated as local. Older or failed
/// metadata responses are not evidence that a model runs on this device.
async fn chat_capable_models(
    client: &reqwest::Client,
    endpoint: &str,
    installed: &[String],
) -> Vec<String> {
    let reports = futures::future::join_all(installed.iter().map(|model| async move {
        let name = model.to_ascii_lowercase();
        let name = name.strip_suffix(":latest").unwrap_or(&name);
        if name.ends_with(":cloud") || name.ends_with("-cloud") || name.ends_with(":remote") {
            return None;
        }
        let response = client
            .post(format!("{endpoint}/api/show"))
            .json(&serde_json::json!({ "model": model }))
            .send()
            .await
            .ok()?
            .error_for_status()
            .ok()?;
        let report = response.json::<OllamaShowResponse>().await.ok()?;
        report.provides_local_completion().then(|| model.clone())
    }))
    .await;
    reports.into_iter().flatten().collect()
}

async fn fetch_ollama_version(
    client: &reqwest::Client,
    endpoint: &str,
) -> Result<Option<String>, String> {
    let response = client
        .get(format!("{endpoint}/api/version"))
        .send()
        .await
        .map_err(|error| format!("Connect to Ollama: {error}"))?;
    if !response.status().is_success() {
        return Err(format!("Ollama version returned {}", response.status()));
    }
    let parsed: OllamaVersionResponse = response
        .json()
        .await
        .map_err(|error| format!("Parse Ollama version: {error}"))?;
    Ok(parsed.version)
}

fn handle_pull_line(app: &AppHandle, model: &str, line: &str) -> Result<(), String> {
    let chunk: OllamaPullChunk =
        serde_json::from_str(line).map_err(|error| format!("Parse Ollama pull event: {error}"))?;
    if let Some(error) = chunk.error {
        emit_pull_event(app, model, "failed", None, &error, chunk.digest.as_deref());
        return Err(error);
    }
    let progress = match (chunk.completed, chunk.total) {
        (Some(completed), Some(total)) if total > 0 => {
            Some((completed as f64 / total as f64).clamp(0.0, 1.0))
        }
        _ => None,
    };
    let status = chunk.status.unwrap_or_else(|| "running".to_string());
    emit_pull_event(
        app,
        model,
        &status,
        progress,
        &status,
        chunk.digest.as_deref(),
    );
    Ok(())
}

fn emit_pull_event(
    app: &AppHandle,
    model: &str,
    status: &str,
    progress: Option<f64>,
    message: &str,
    digest: Option<&str>,
) {
    let _ = app.emit(
        "local-model:pull",
        LocalModelPullEvent {
            model: model.to_string(),
            status: status.to_string(),
            progress,
            message: message.to_string(),
            digest: digest.map(str::to_string),
        },
    );
}

fn hardware_snapshot() -> LocalHardwareSnapshot {
    let cpu_threads = std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(1);
    let memory_bytes = total_memory_bytes();
    let hardware_class = classify_hardware(cpu_threads, memory_bytes);

    LocalHardwareSnapshot {
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        cpu_threads,
        memory_bytes,
        hardware_class,
        supports_managed_sidecar: matches!(std::env::consts::OS, "macos" | "windows" | "linux"),
    }
}

fn classify_hardware(cpu_threads: usize, memory_bytes: Option<u64>) -> LocalHardwareClass {
    let memory_gb = memory_bytes.map(|bytes| bytes / 1_073_741_824);
    match (cpu_threads, memory_gb) {
        (_, Some(gb)) if gb >= 32 => LocalHardwareClass::High,
        (threads, Some(gb)) if threads >= 6 && gb >= 12 => LocalHardwareClass::Balanced,
        (threads, None) if threads >= 12 => LocalHardwareClass::High,
        (threads, None) if threads >= 6 => LocalHardwareClass::Balanced,
        _ => LocalHardwareClass::Small,
    }
}

fn local_catalog_entries() -> Vec<LocalModelCatalogEntry> {
    local_catalog_data()
        .models
        .iter()
        .map(|model| LocalModelCatalogEntry {
            id: model.id.clone(),
            display_name: model.display_name.clone(),
            provider_type: model.provider_type.clone(),
            model: model.model.clone(),
            runtime_id: model.runtime_id.clone(),
            role: model.role.clone(),
            required_memory_gb: model.required_memory_gb,
            context_window_tokens: model.context_window_tokens,
            supports_tools: model.supports_tools,
            supports_vision: model.supports_vision,
            license_name: model.license_name.clone(),
            license_url: model.license_url.clone(),
            recommended_for: model.recommended_for.clone(),
        })
        .collect()
}

/// Vision capability from the bundled local catalog; `None` when the
/// (provider, model) pair is not a bundled local model.
pub fn local_catalog_supports_vision(provider_type: &str, model: &str) -> Option<bool> {
    local_catalog_entries()
        .into_iter()
        .find(|entry| entry.provider_type == provider_type && entry.model == model)
        .map(|entry| entry.supports_vision)
}

fn total_memory_bytes() -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        macos_total_memory_bytes()
    }
    #[cfg(target_os = "linux")]
    {
        linux_total_memory_bytes()
    }
    #[cfg(target_os = "windows")]
    {
        windows_total_memory_bytes()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        None
    }
}

#[cfg(target_os = "macos")]
fn macos_total_memory_bytes() -> Option<u64> {
    let name = std::ffi::CString::new("hw.memsize").ok()?;
    let mut value: u64 = 0;
    let mut size = std::mem::size_of::<u64>();
    let result = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            &mut value as *mut u64 as *mut libc::c_void,
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    (result == 0).then_some(value)
}

#[cfg(target_os = "linux")]
fn linux_total_memory_bytes() -> Option<u64> {
    let meminfo = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = meminfo.lines().find(|line| line.starts_with("MemTotal:"))?;
    let kb = line.split_whitespace().nth(1)?.parse::<u64>().ok()?;
    kb.checked_mul(1024)
}

#[cfg(target_os = "windows")]
fn windows_total_memory_bytes() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
    (ok != 0).then_some(status.ullTotalPhys)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A loopback Ollama that answers `/api/show` per model from `reports`
    /// (an absent model gets a 500). Hermetic: binds port 0 and never
    /// touches a real Ollama.
    async fn stub_ollama_show(reports: &'static [(&'static str, &'static str)]) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("stub Ollama should bind a loopback port");
        let address = listener
            .local_addr()
            .expect("stub Ollama should report its port");
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    let mut buffer = [0u8; 1024];
                    // Read until the JSON body closes: requests are small.
                    while !request.ends_with(b"}") {
                        match stream.read(&mut buffer).await {
                            Ok(0) | Err(_) => return,
                            Ok(read) => request.extend_from_slice(&buffer[..read]),
                        }
                    }
                    let text = String::from_utf8_lossy(&request);
                    let body = text.split("\r\n\r\n").nth(1).unwrap_or("");
                    let model = serde_json::from_str::<serde_json::Value>(body)
                        .ok()
                        .and_then(|json| json["model"].as_str().map(str::to_string))
                        .unwrap_or_default();
                    let (status, answer) = reports
                        .iter()
                        .find(|(name, _)| *name == model)
                        .map(|(_, answer)| ("200 OK", *answer))
                        .unwrap_or(("500 Internal Server Error", "{}"));
                    let response = format!(
                        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\n\
                         content-length: {}\r\nconnection: close\r\n\r\n{answer}",
                        answer.len()
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                    let _ = stream.flush().await;
                });
            }
        });
        format!("http://{address}")
    }

    #[tokio::test]
    async fn chat_models_follow_ollamas_capability_report() {
        let endpoint = stub_ollama_show(&[
            // Pulled last, so Ollama lists it first; a name rule cannot tell.
            ("team-retriever:latest", r#"{"capabilities":["embedding"]}"#),
            (
                "mxbai-embed-large:latest",
                r#"{"capabilities":["embedding"]}"#,
            ),
            (
                "qwen3:14b",
                r#"{"capabilities":["completion","tools","thinking"]}"#,
            ),
            ("work-alias:latest", r#"{"capabilities":["completion"],"remote_model":"cloud-model","remote_host":"https://example.invalid"}"#),
            ("kimi-k2.5:cloud", r#"{"capabilities":["completion"]}"#),
            ("example-cloud:latest", r#"{"capabilities":["completion"]}"#),
            // Missing capabilities do not establish local completion.
            ("llama3.1:8b", r#"{"modelfile":"FROM llama3.1"}"#),
            ("all-minilm:latest", r#"{"modelfile":"FROM all-minilm"}"#),
        ])
        .await;
        let client = local_runtime_client(std::time::Duration::from_secs(3)).unwrap();
        let installed: Vec<String> = [
            "team-retriever:latest",
            "mxbai-embed-large:latest",
            "qwen3:14b",
            "llama3.1:8b",
            "all-minilm:latest",
            "work-alias:latest",
            "kimi-k2.5:cloud",
            "example-cloud:latest",
            // No answer at all (a failed request) is not evidence.
            "nomic-embed-text:latest",
            "gemma4:e4b",
        ]
        .map(String::from)
        .to_vec();

        assert_eq!(
            chat_capable_models(&client, &endpoint, &installed).await,
            ["qwen3:14b"]
        );
    }

    fn apple_silicon_32gb() -> LocalHardwareSnapshot {
        LocalHardwareSnapshot {
            os: "macos".to_string(),
            arch: "aarch64".to_string(),
            cpu_threads: 12,
            memory_bytes: Some(32 * 1_073_741_824),
            hardware_class: LocalHardwareClass::High,
            supports_managed_sidecar: true,
        }
    }

    #[test]
    fn classifies_small_balanced_and_high_hardware() {
        assert_eq!(
            classify_hardware(4, Some(8 * 1_073_741_824)),
            LocalHardwareClass::Small
        );
        assert_eq!(
            classify_hardware(8, Some(16 * 1_073_741_824)),
            LocalHardwareClass::Balanced
        );
        assert_eq!(
            classify_hardware(12, Some(32 * 1_073_741_824)),
            LocalHardwareClass::High
        );
    }

    #[test]
    fn catalog_data_contract_holds() {
        let data = local_catalog_data();
        assert_eq!(data.schema_version, LOCAL_CATALOG_SCHEMA_VERSION);
        let mut ids = HashSet::new();
        let mut tags = HashSet::new();
        for model in &data.models {
            assert!(ids.insert(model.id.as_str()), "duplicate model id");
            assert!(tags.insert(model.model.as_str()), "duplicate ollama tag");
            assert!(model.required_memory_gb > 0);
            assert!(model.context_window_tokens > 0);
            assert!(
                model.license_url.starts_with("https://"),
                "license url must be absolute"
            );
            assert!(!model.recommended_for.is_empty());
        }
        for recommended in [
            &data.default_model_id,
            &data.recommended_by_hardware.small,
            &data.recommended_by_hardware.balanced,
            &data.recommended_by_hardware.high,
        ] {
            assert!(
                ids.contains(recommended.as_str()),
                "catalog references unknown model '{recommended}'"
            );
        }
    }

    #[test]
    fn catalog_has_default_and_hardware_recommendations() {
        let entries = local_catalog_entries();
        assert!(entries.iter().any(|entry| entry.id == "phi4-mini"));
        assert!(entries
            .iter()
            .any(|entry| entry.id == "gemma4-e4b" && entry.role == "default"));
        assert!(entries
            .iter()
            .any(|entry| entry.id == "devstral-24b" && entry.role == "coding"));
        // Gemma 4 is multimodal on every Ollama tag (verified against the
        // Ollama library page); the old catalog conservatively said false.
        for id in [
            "gemma4-e2b",
            "gemma4-e4b",
            "gemma4-12b",
            "gemma4-26b",
            "gemma4-31b",
        ] {
            assert!(
                entries
                    .iter()
                    .any(|entry| entry.id == id && entry.supports_vision),
                "{id} should advertise vision"
            );
        }
        // Devstral is text-only per its Ollama library page.
        assert!(entries
            .iter()
            .any(|entry| entry.id == "devstral-24b" && !entry.supports_vision));
    }

    #[test]
    fn vision_lookup_knows_bundled_models_only() {
        assert_eq!(
            local_catalog_supports_vision("ollama", "gemma4:e4b"),
            Some(true)
        );
        assert_eq!(
            local_catalog_supports_vision("ollama", "devstral:24b"),
            Some(false)
        );
        assert_eq!(local_catalog_supports_vision("ollama", "llava"), None);
        assert_eq!(local_catalog_supports_vision("openai", "gemma4:e4b"), None);
    }

    #[test]
    fn mlx_supported_on_32gb_apple_silicon_with_019() {
        let report = mlx_report(&apple_silicon_32gb(), Some("0.19.0"), false);
        assert!(report.apple_silicon);
        assert!(report.unified_memory_sufficient);
        assert!(report.mlx_capable_version);
        assert!(report.supported);
        assert!(!report.env_requested);
        assert!(report.recommendation.contains("OLLAMA_USE_MLX=1"));
    }

    #[test]
    fn mlx_env_requested_is_reported_honestly() {
        let report = mlx_report(&apple_silicon_32gb(), Some("0.20.1"), true);
        assert!(report.supported && report.env_requested);
        // The report must not claim the server runs MLX — only that this
        // process asked for it.
        assert!(report.recommendation.contains("server process"));
    }

    #[test]
    fn mlx_rejected_below_019() {
        let report = mlx_report(&apple_silicon_32gb(), Some("0.18.9"), false);
        assert!(!report.mlx_capable_version);
        assert!(!report.supported);
        assert!(report.recommendation.contains("0.19"));
    }

    #[test]
    fn mlx_rejected_without_enough_memory_or_version() {
        let mut hardware = apple_silicon_32gb();
        hardware.memory_bytes = Some(16 * 1_073_741_824);
        let report = mlx_report(&hardware, Some("0.19.0"), false);
        assert!(!report.unified_memory_sufficient);
        assert!(!report.supported);

        let report = mlx_report(&apple_silicon_32gb(), None, false);
        assert!(!report.supported);
        assert!(!report.mlx_capable_version);
    }

    #[test]
    fn mlx_rejected_off_apple_silicon() {
        let mut hardware = apple_silicon_32gb();
        hardware.os = "windows".to_string();
        hardware.arch = "x86_64".to_string();
        let report = mlx_report(&hardware, Some("0.19.0"), false);
        assert!(!report.apple_silicon);
        assert!(!report.supported);
    }

    #[test]
    fn mlx_version_parsing_handles_future_and_garbage() {
        assert!(ollama_version_supports_mlx(Some("1.2.0")));
        assert!(ollama_version_supports_mlx(Some("0.19")));
        assert!(!ollama_version_supports_mlx(Some("0.9.4")));
        assert!(!ollama_version_supports_mlx(Some("not-a-version")));
        assert!(!ollama_version_supports_mlx(Some("")));
        assert!(!ollama_version_supports_mlx(None));
    }

    #[test]
    fn pull_accepts_curated_chat_and_embedding_tags() {
        assert!(is_pullable_model("gemma4:e4b"));
        assert!(is_pullable_model("nomic-embed-text"));
        assert!(is_pullable_model("embeddinggemma:300m"));
        assert!(!is_pullable_model("some-random-model:99b"));
        assert!(!is_pullable_model(""));
    }

    #[test]
    fn embedding_status_marks_installed_tags() {
        let installed = vec![
            "nomic-embed-text:latest".to_string(),
            "qwen3:32b".to_string(),
        ];
        let statuses = embedding_model_statuses(&installed);
        assert_eq!(
            statuses.len(),
            local_embeddings::local_embedding_models().len()
        );
        let nomic = statuses
            .iter()
            .find(|status| status.id == "nomic-embed-text")
            .expect("nomic status present");
        // `nomic-embed-text:latest` is the same model as `nomic-embed-text`.
        assert!(nomic.installed);
        let gemma = statuses
            .iter()
            .find(|status| status.id == "embeddinggemma")
            .expect("gemma status present");
        assert!(!gemma.installed);
    }
}
