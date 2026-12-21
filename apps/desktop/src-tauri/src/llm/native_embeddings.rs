//! Managed, authenticated native embeddings. No Tauri, UI, cloud, or Ollama.
//!
//! The bundled executable is a separate process so its ggml cannot bind to
//! whisper's independently versioned symbols. Weights are installed only by
//! an explicit install call; inference never downloads them.

use futures::StreamExt;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Once, OnceLock, Weak};
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::sync::{watch, Semaphore};

const CATALOG: &str = include_str!("../../../src/catalog/local-model-catalog.v1.json");
const RUNTIME_CONTRACT: &str = "llama.cpp-b11475-mean-l2-v1";
// These are part of the persisted vector space. Changing them requires a new
// runtime contract and stored model id; the focused contract lock freezes v1.
#[cfg(any(unix, test))]
const RUNTIME_SPACE_ARGS: &[&str] = &[
    "--embeddings",
    "--ctx-size",
    "8192",
    "--batch-size",
    "8192",
    "--ubatch-size",
    "8192",
    "--parallel",
    "1",
    "--n-gpu-layers",
    "99",
    "--pooling",
    "mean",
    "--embd-normalize",
    "2",
];
const IDLE_SHUTDOWN: Duration = Duration::from_secs(120);
const STARTUP_TIMEOUT: Duration = Duration::from_secs(60);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_PENDING_REQUESTS: usize = 4;
const MAX_INPUTS: usize = 64;
const MAX_INPUT_BYTES: usize = 128 * 1024;
const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeEmbeddingWeights {
    pub url: String,
    pub revision: String,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeEmbeddingModel {
    pub id: String,
    pub stored_model_id: String,
    pub choice_value: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    pub weights: NativeEmbeddingWeights,
    pub dimensions: usize,
    pub stored_dimensions: usize,
    pub context_tokens: usize,
    pub query_prefix: String,
    pub document_prefix: String,
    pub runtime_contract: String,
}

pub fn models() -> &'static [NativeEmbeddingModel] {
    static MODELS: OnceLock<Vec<NativeEmbeddingModel>> = OnceLock::new();
    MODELS.get_or_init(|| {
        let catalog: serde_json::Value =
            serde_json::from_str(CATALOG).expect("bundled model catalog must parse");
        catalog["embeddingModels"]
            .as_array()
            .expect("bundled model catalog must contain embeddingModels")
            .iter()
            .filter(|model| model["runtime"] == "native")
            .map(|value| {
                let model: NativeEmbeddingModel = serde_json::from_value(value.clone())
                    .expect("native embedding catalog contract must parse");
                validate_model_spec(&model)
                    .expect("native embedding catalog contract must be valid");
                model
            })
            .collect()
    })
}

pub fn resolve_model(choice: &str) -> Option<&'static NativeEmbeddingModel> {
    let choice = choice.trim();
    models().iter().find(|model| {
        model.id == choice
            || model.stored_model_id == choice
            || model.choice_value == choice
            || model.aliases.iter().any(|alias| alias == choice)
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmbedRole {
    Document,
    Query,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeEmbeddingErrorCode {
    UnknownModel,
    UnsupportedPlatform,
    RuntimeUnavailable,
    NotInstalled,
    CorruptModel,
    Busy,
    Cancelled,
    DownloadFailed,
    LoadFailed,
    Timeout,
    ContextExceeded,
    ShapeMismatch,
    StorageFailed,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeEmbeddingError {
    pub code: NativeEmbeddingErrorCode,
    pub message: String,
}

impl NativeEmbeddingError {
    fn new(code: NativeEmbeddingErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for NativeEmbeddingError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for NativeEmbeddingError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeEmbeddingState {
    UnsupportedPlatform,
    RuntimeMissing,
    NotInstalled,
    Installing,
    Ready,
    Corrupt,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeEmbeddingStatus {
    pub model_id: String,
    pub state: NativeEmbeddingState,
    pub installed: bool,
    pub supported: bool,
    pub engine_available: bool,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeEmbeddingProgressStatus {
    Downloading,
    Verifying,
    Completed,
    Cancelled,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeEmbeddingProgress {
    pub model_id: String,
    pub status: NativeEmbeddingProgressStatus,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub progress: f64,
    pub message: String,
}

struct InstallState {
    model_id: String,
    cancelled: watch::Sender<bool>,
    downloaded: Arc<AtomicU64>,
}

struct RunningProcess {
    child: Child,
    // Holding this keeps the private socket directory alive until the child exits.
    _socket_dir: tempfile::TempDir,
    client: reqwest::Client,
    model_id: String,
    last_used: Instant,
    session_record: PathBuf,
}

impl Drop for RunningProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.session_record);
    }
}

struct Inner {
    models_dir: PathBuf,
    runtime_dir: Option<PathBuf>,
    sessions_dir: PathBuf,
    running: Mutex<Option<RunningProcess>>,
    installing: Mutex<Option<InstallState>>,
    corrupt_models: Mutex<HashSet<String>>,
    inference: tokio::sync::Mutex<()>,
    pending: Semaphore,
    stopped: AtomicBool,
}

impl Inner {
    fn shutdown(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        if let Some(install) = self.installing.lock().as_ref() {
            let _ = install.cancelled.send(true);
        }
        self.running.lock().take();
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// Normal application exits can skip Rust drops. The hook owns no runtime and
// uses weak references, so constructing/dropping managers in tests is harmless.
static MANAGERS: OnceLock<Mutex<Vec<Weak<Inner>>>> = OnceLock::new();
static EXIT_HOOK: Once = Once::new();

extern "C" fn shutdown_at_exit() {
    if let Some(managers) = MANAGERS.get().and_then(|managers| managers.try_lock()) {
        for inner in managers.iter().filter_map(Weak::upgrade) {
            inner.stopped.store(true, Ordering::SeqCst);
            if let Some(mut running) = inner.running.try_lock() {
                running.take();
            }
        }
    }
}

#[derive(Clone)]
pub struct NativeEmbeddingManager {
    inner: Arc<Inner>,
}

impl NativeEmbeddingManager {
    pub fn new(app_data_dir: PathBuf, runtime_dir: Option<PathBuf>) -> Self {
        let sessions_dir = app_data_dir.join("embeddings").join("runtime_sessions");
        reap_orphaned_runtimes(&sessions_dir);
        let inner = Arc::new(Inner {
            models_dir: app_data_dir.join("embeddings").join("models"),
            runtime_dir,
            sessions_dir,
            running: Mutex::new(None),
            installing: Mutex::new(None),
            corrupt_models: Mutex::new(HashSet::new()),
            inference: tokio::sync::Mutex::new(()),
            pending: Semaphore::new(MAX_PENDING_REQUESTS),
            stopped: AtomicBool::new(false),
        });
        let mut managers = MANAGERS.get_or_init(|| Mutex::new(Vec::new())).lock();
        managers.retain(|manager| manager.strong_count() > 0);
        managers.push(Arc::downgrade(&inner));
        EXIT_HOOK.call_once(|| {
            // SAFETY: plain C callback without captured references.
            unsafe { libc::atexit(shutdown_at_exit) };
        });
        Self { inner }
    }

    pub fn shutdown(&self) {
        self.inner.shutdown();
    }

    pub async fn status(
        &self,
        model_id: &str,
    ) -> Result<NativeEmbeddingStatus, NativeEmbeddingError> {
        let model = require_model(model_id)?;
        self.model_status(model).await
    }

    async fn model_status(
        &self,
        model: &NativeEmbeddingModel,
    ) -> Result<NativeEmbeddingStatus, NativeEmbeddingError> {
        let supported = platform_supported();
        let engine_available = self
            .inner
            .runtime_dir
            .as_ref()
            .is_some_and(|path| path.join("llama-server").is_file());
        let metadata = tokio::fs::metadata(self.model_path(model)).await.ok();
        let known_corrupt = self.inner.corrupt_models.lock().contains(&model.id);
        let installed = !known_corrupt
            && metadata
                .as_ref()
                .is_some_and(|entry| entry.is_file() && entry.len() == model.weights.bytes);
        let installing = self.inner.installing.lock();
        let installation = installing
            .as_ref()
            .filter(|state| state.model_id == model.id);
        let downloaded_bytes = installation
            .map_or(if installed { model.weights.bytes } else { 0 }, |state| {
                state.downloaded.load(Ordering::Relaxed)
            });
        let (state, message) = if !supported {
            (NativeEmbeddingState::UnsupportedPlatform, "Native EmbeddingGemma 2 requires an Apple Silicon Mac running macOS 13.3 or newer.")
        } else if !engine_available {
            (
                NativeEmbeddingState::RuntimeMissing,
                "This GlassWork build does not include the native embedding runtime. Install a GlassWork build with local embedding support.",
            )
        } else if installation.is_some() {
            (
                NativeEmbeddingState::Installing,
                "Downloading the local embedding model.",
            )
        } else if installed {
            (
                NativeEmbeddingState::Ready,
                "The local embedding model is installed.",
            )
        } else if metadata.is_some() {
            (
                NativeEmbeddingState::Corrupt,
                "The local embedding model is incomplete. Download it again.",
            )
        } else {
            (
                NativeEmbeddingState::NotInstalled,
                "Download EmbeddingGemma 2 in the embedder picker to use local semantic retrieval.",
            )
        };
        Ok(NativeEmbeddingStatus {
            model_id: model.id.clone(),
            state,
            installed,
            supported,
            engine_available,
            downloaded_bytes,
            total_bytes: model.weights.bytes,
            message: message.to_string(),
        })
    }

    pub fn cancel_install(&self, model_id: &str) -> Result<(), NativeEmbeddingError> {
        let model = require_model(model_id)?;
        if let Some(state) = self
            .inner
            .installing
            .lock()
            .as_ref()
            .filter(|state| state.model_id == model.id)
        {
            let _ = state.cancelled.send(true);
        }
        Ok(())
    }

    pub async fn install(
        &self,
        model_id: &str,
        progress: impl Fn(NativeEmbeddingProgress) + Send + Sync,
    ) -> Result<NativeEmbeddingStatus, NativeEmbeddingError> {
        let model = require_model(model_id)?;
        self.require_available()?;
        let (cancelled, mut cancel_rx) = watch::channel(false);
        let downloaded = Arc::new(AtomicU64::new(0));
        {
            let mut installing = self.inner.installing.lock();
            if installing.is_some() {
                return Err(error(
                    NativeEmbeddingErrorCode::Busy,
                    "A local embedding download is already running.",
                ));
            }
            *installing = Some(InstallState {
                model_id: model.id.clone(),
                cancelled,
                downloaded: downloaded.clone(),
            });
        }
        let guard = InstallGuard(self.inner.clone());
        let path = self.model_path(model);
        let report = |status, message: &str| {
            let bytes = downloaded.load(Ordering::Relaxed);
            progress(NativeEmbeddingProgress {
                model_id: model.id.clone(),
                status,
                downloaded_bytes: bytes,
                total_bytes: model.weights.bytes,
                progress: bytes as f64 / model.weights.bytes as f64,
                message: message.to_string(),
            });
        };
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .timeout(Duration::from_secs(30 * 60))
            .https_only(true)
            .build()
            .map_err(|_| {
                error(
                    NativeEmbeddingErrorCode::DownloadFailed,
                    "Could not start the model download.",
                )
            })?;
        let result =
            download_weights(&client, model, &path, &mut cancel_rx, &downloaded, &report).await;
        drop(guard);
        match result {
            Ok(()) => {
                self.inner.corrupt_models.lock().remove(&model.id);
                report(
                    NativeEmbeddingProgressStatus::Completed,
                    "The local embedding model is ready.",
                );
                self.status(model_id).await
            }
            Err(error) => {
                let state = if error.code == NativeEmbeddingErrorCode::Cancelled {
                    NativeEmbeddingProgressStatus::Cancelled
                } else {
                    NativeEmbeddingProgressStatus::Failed
                };
                report(state, &error.message);
                Err(error)
            }
        }
    }

    pub async fn embed_texts(
        &self,
        model_id: &str,
        role: EmbedRole,
        inputs: &[String],
    ) -> Result<Vec<Vec<f32>>, NativeEmbeddingError> {
        let model = require_model(model_id)?;
        self.require_available()?;
        if inputs.is_empty() {
            return Ok(Vec::new());
        }
        let prepared = prepare_inputs(model, role, inputs)?;
        let _pending = self.inner.pending.try_acquire().map_err(|_| {
            error(
                NativeEmbeddingErrorCode::Busy,
                "The local embedding runtime is busy. Try again shortly.",
            )
        })?;
        let _inference = self.inner.inference.lock().await;
        let mut request_guard = RuntimeRequestGuard {
            inner: self.inner.clone(),
            finished: false,
        };
        if self.inner.stopped.load(Ordering::SeqCst) {
            return Err(cancelled_error());
        }
        let client = self.ensure_running(model).await?;
        let result = tokio::time::timeout(REQUEST_TIMEOUT, infer(&client, model, &prepared))
            .await
            .map_err(|_| {
                error(
                    NativeEmbeddingErrorCode::Timeout,
                    "The local embedding request timed out.",
                )
            })
            .and_then(|result| result);
        if result.is_err() {
            self.inner.running.lock().take();
        } else if let Some(running) = self.inner.running.lock().as_mut() {
            running.last_used = Instant::now();
        }
        self.schedule_idle_shutdown();
        request_guard.finished = true;
        result
    }

    fn model_path(&self, model: &NativeEmbeddingModel) -> PathBuf {
        self.inner
            .models_dir
            .join(&model.id)
            .join(&model.weights.revision)
            .join("model.gguf")
    }

    fn require_available(&self) -> Result<(), NativeEmbeddingError> {
        if self.inner.stopped.load(Ordering::SeqCst) {
            return Err(cancelled_error());
        }
        if !platform_supported() {
            return Err(error(NativeEmbeddingErrorCode::UnsupportedPlatform, "Native EmbeddingGemma 2 requires an Apple Silicon Mac running macOS 13.3 or newer."));
        }
        if !self
            .inner
            .runtime_dir
            .as_ref()
            .is_some_and(|path| path.join("llama-server").is_file())
        {
            return Err(error(
                NativeEmbeddingErrorCode::RuntimeUnavailable,
                "This GlassWork build does not include the native embedding runtime. Install a GlassWork build with local embedding support.",
            ));
        }
        Ok(())
    }

    async fn ensure_running(
        &self,
        model: &'static NativeEmbeddingModel,
    ) -> Result<reqwest::Client, NativeEmbeddingError> {
        {
            let mut running = self.inner.running.lock();
            if let Some(process) = running.as_mut() {
                if process.model_id == model.stored_model_id
                    && process.child.try_wait().ok() == Some(None)
                {
                    return Ok(process.client.clone());
                }
            }
            running.take();
        }
        let weights_path = self.model_path(model);
        self.verify_model_weights(model).await?;
        if self.inner.stopped.load(Ordering::SeqCst) {
            return Err(cancelled_error());
        }
        let process = spawn_runtime(
            self.inner.runtime_dir.as_deref().ok_or_else(|| {
                error(
                    NativeEmbeddingErrorCode::RuntimeUnavailable,
                    "This build has no native embedding runtime location.",
                )
            })?,
            &self.inner.sessions_dir,
            &weights_path,
            model,
        )?;
        let client = process.client.clone();
        {
            let mut running = self.inner.running.lock();
            if self.inner.stopped.load(Ordering::SeqCst) {
                return Err(cancelled_error());
            }
            *running = Some(process);
        }
        let readiness = tokio::time::timeout(STARTUP_TIMEOUT, async {
            loop {
                if self.inner.stopped.load(Ordering::SeqCst) {
                    return Err(cancelled_error());
                }
                let alive = self
                    .inner
                    .running
                    .lock()
                    .as_mut()
                    .is_some_and(|process| process.child.try_wait().ok() == Some(None));
                if !alive {
                    return Err(error(
                        NativeEmbeddingErrorCode::LoadFailed,
                        "The native embedding runtime stopped while loading the model.",
                    ));
                }
                // Unlike /health, /v1/models requires our private bearer key.
                if client
                    .get("http://localhost/v1/models")
                    .send()
                    .await
                    .is_ok_and(|response| response.status().is_success())
                {
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .map_err(|_| {
            error(
                NativeEmbeddingErrorCode::Timeout,
                "The native embedding runtime did not start within 60 seconds.",
            )
        })
        .and_then(|result| result);
        if let Err(error) = readiness {
            self.inner.running.lock().take();
            return Err(error);
        }
        Ok(client)
    }

    async fn verify_model_weights(
        &self,
        model: &NativeEmbeddingModel,
    ) -> Result<(), NativeEmbeddingError> {
        let checked_path = self.model_path(model);
        let weights = model.weights.clone();
        let verification =
            tokio::task::spawn_blocking(move || verify_weights(&checked_path, &weights))
                .await
                .map_err(|_| {
                    error(
                        NativeEmbeddingErrorCode::CorruptModel,
                        "Could not verify the local embedding model.",
                    )
                })?;
        if let Err(failure) = verification {
            if failure.code == NativeEmbeddingErrorCode::CorruptModel {
                self.inner.corrupt_models.lock().insert(model.id.clone());
            }
            return Err(failure);
        }
        self.inner.corrupt_models.lock().remove(&model.id);
        Ok(())
    }

    fn schedule_idle_shutdown(&self) {
        let weak = Arc::downgrade(&self.inner);
        tokio::spawn(async move {
            tokio::time::sleep(IDLE_SHUTDOWN).await;
            let Some(inner) = weak.upgrade() else {
                return;
            };
            // The same lock covers inference and loading, so an idle timer
            // cannot kill an active request or newly loaded replacement.
            let _inference = inner.inference.lock().await;
            let mut running = inner.running.lock();
            if running
                .as_ref()
                .is_some_and(|process| process.last_used.elapsed() >= IDLE_SHUTDOWN)
            {
                running.take();
            }
        });
    }
}

struct InstallGuard(Arc<Inner>);
impl Drop for InstallGuard {
    fn drop(&mut self) {
        self.0.installing.lock().take();
    }
}

struct RuntimeRequestGuard {
    inner: Arc<Inner>,
    finished: bool,
}

impl Drop for RuntimeRequestGuard {
    fn drop(&mut self) {
        // A cancelled future must not leave a loading or busy server alive
        // indefinitely, before the normal idle timer has been scheduled.
        if !self.finished {
            self.inner.running.lock().take();
        }
    }
}

struct PartialFile(PathBuf);
impl Drop for PartialFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn error(code: NativeEmbeddingErrorCode, message: &str) -> NativeEmbeddingError {
    NativeEmbeddingError::new(code, message)
}

fn cancelled_error() -> NativeEmbeddingError {
    error(
        NativeEmbeddingErrorCode::Cancelled,
        "The local embedding operation was cancelled.",
    )
}

fn require_model(model_id: &str) -> Result<&'static NativeEmbeddingModel, NativeEmbeddingError> {
    resolve_model(model_id).ok_or_else(|| {
        error(
            NativeEmbeddingErrorCode::UnknownModel,
            "This native embedding model is not included in the catalog.",
        )
    })
}

fn validate_model_spec(model: &NativeEmbeddingModel) -> Result<(), NativeEmbeddingError> {
    let component = |value: &str| {
        !value.is_empty()
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    };
    let valid = component(&model.id)
        && component(&model.weights.revision)
        && model.stored_model_id.starts_with("native:")
        && model.choice_value.starts_with("local:")
        && model.runtime_contract == RUNTIME_CONTRACT
        && model.dimensions == 768
        && model.stored_dimensions > 0
        && model.stored_dimensions <= model.dimensions
        && model.context_tokens > 0
        && model.context_tokens <= 8192
        && model.weights.bytes > 0
        && model.weights.sha256.len() == 64
        && model
            .weights
            .sha256
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
        && reqwest::Url::parse(&model.weights.url).is_ok_and(|url| {
            url.scheme() == "https" && url.username().is_empty() && url.password().is_none()
        });
    if valid {
        Ok(())
    } else {
        Err(error(
            NativeEmbeddingErrorCode::UnknownModel,
            "The native embedding catalog entry has an invalid runtime contract.",
        ))
    }
}

fn supported_version(os: &str, arch: &str, version: &str) -> bool {
    if os != "macos" || arch != "aarch64" {
        return false;
    }
    let mut parts = version.trim().split('.').map(str::parse::<u32>);
    matches!((parts.next(), parts.next()), (Some(Ok(major)), Some(Ok(minor))) if (major, minor) >= (13, 3))
}

fn platform_supported() -> bool {
    static SUPPORTED: OnceLock<bool> = OnceLock::new();
    *SUPPORTED.get_or_init(|| {
        if !cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            return false;
        }
        std::process::Command::new("/usr/bin/sw_vers")
            .arg("-productVersion")
            .output()
            .ok()
            .filter(|output| output.status.success())
            .is_some_and(|output| {
                supported_version(
                    std::env::consts::OS,
                    std::env::consts::ARCH,
                    &String::from_utf8_lossy(&output.stdout),
                )
            })
    })
}

fn verify_weights(
    path: &Path,
    weights: &NativeEmbeddingWeights,
) -> Result<(), NativeEmbeddingError> {
    let mut file = std::fs::File::open(path).map_err(|failure| {
        if failure.kind() == std::io::ErrorKind::NotFound {
            error(
                NativeEmbeddingErrorCode::NotInstalled,
                "Download EmbeddingGemma 2 in the embedder picker before indexing with it.",
            )
        } else {
            error(
                NativeEmbeddingErrorCode::StorageFailed,
                "Could not read the local embedding model.",
            )
        }
    })?;
    let metadata = file.metadata().map_err(|_| {
        error(
            NativeEmbeddingErrorCode::StorageFailed,
            "Could not inspect the local embedding model.",
        )
    })?;
    if !metadata.is_file() || metadata.len() != weights.bytes {
        return Err(error(
            NativeEmbeddingErrorCode::CorruptModel,
            "The local embedding model has the wrong size. Download it again.",
        ));
    }
    let mut hash = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let count = file.read(&mut buffer).map_err(|_| {
            error(
                NativeEmbeddingErrorCode::StorageFailed,
                "Could not verify the local embedding model.",
            )
        })?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
    }
    if format!("{:x}", hash.finalize()) != weights.sha256 {
        return Err(error(
            NativeEmbeddingErrorCode::CorruptModel,
            "The local embedding model checksum changed. Download it again.",
        ));
    }
    Ok(())
}

async fn download_weights(
    client: &reqwest::Client,
    model: &NativeEmbeddingModel,
    destination: &Path,
    cancelled: &mut watch::Receiver<bool>,
    downloaded: &AtomicU64,
    report: &(impl Fn(NativeEmbeddingProgressStatus, &str) + Send + Sync),
) -> Result<(), NativeEmbeddingError> {
    let parent = destination.parent().ok_or_else(|| {
        error(
            NativeEmbeddingErrorCode::StorageFailed,
            "Invalid embedding model directory.",
        )
    })?;
    tokio::fs::create_dir_all(parent).await.map_err(|_| {
        error(
            NativeEmbeddingErrorCode::StorageFailed,
            "Could not create the embedding model directory.",
        )
    })?;
    let partial = PartialFile(parent.join(format!("model-{}.partial", uuid::Uuid::new_v4())));
    report(
        NativeEmbeddingProgressStatus::Downloading,
        "Downloading the local embedding model.",
    );
    let response = tokio::select! {
        biased;
        _ = wait_cancelled(cancelled) => return Err(cancelled_error()),
        response = client.get(&model.weights.url).send() => response.map_err(|_| error(NativeEmbeddingErrorCode::DownloadFailed, "The local embedding model download failed. Check your connection and retry."))?,
    };
    if !response.status().is_success() {
        return Err(error(
            NativeEmbeddingErrorCode::DownloadFailed,
            "The model download server returned an error.",
        ));
    }
    if response
        .content_length()
        .is_some_and(|length| length > model.weights.bytes)
    {
        return Err(error(
            NativeEmbeddingErrorCode::CorruptModel,
            "The model download is larger than its pinned size.",
        ));
    }
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&partial.0)
        .await
        .map_err(|_| {
            error(
                NativeEmbeddingErrorCode::StorageFailed,
                "Could not create the model download file.",
            )
        })?;
    let mut stream = response.bytes_stream();
    let mut hash = Sha256::new();
    let mut total = 0_u64;
    loop {
        let chunk = tokio::select! {
            biased;
            _ = wait_cancelled(cancelled) => return Err(cancelled_error()),
            chunk = stream.next() => chunk,
        };
        let Some(chunk) = chunk else {
            break;
        };
        let chunk = chunk.map_err(|_| {
            error(
                NativeEmbeddingErrorCode::DownloadFailed,
                "The model download was interrupted. Retry the download.",
            )
        })?;
        total = total.saturating_add(chunk.len() as u64);
        if total > model.weights.bytes {
            return Err(error(
                NativeEmbeddingErrorCode::CorruptModel,
                "The model download exceeded its pinned size.",
            ));
        }
        hash.update(&chunk);
        file.write_all(&chunk).await.map_err(|_| {
            error(
                NativeEmbeddingErrorCode::StorageFailed,
                "Could not write the model download.",
            )
        })?;
        downloaded.store(total, Ordering::Relaxed);
        report(
            NativeEmbeddingProgressStatus::Downloading,
            "Downloading the local embedding model.",
        );
    }
    report(
        NativeEmbeddingProgressStatus::Verifying,
        "Verifying the local embedding model.",
    );
    if total != model.weights.bytes || format!("{:x}", hash.finalize()) != model.weights.sha256 {
        return Err(error(
            NativeEmbeddingErrorCode::CorruptModel,
            "The model download checksum did not match. Retry the download.",
        ));
    }
    file.sync_all().await.map_err(|_| {
        error(
            NativeEmbeddingErrorCode::StorageFailed,
            "Could not finish writing the embedding model.",
        )
    })?;
    drop(file);
    if *cancelled.borrow() {
        return Err(cancelled_error());
    }
    tokio::fs::rename(&partial.0, destination)
        .await
        .map_err(|_| {
            error(
                NativeEmbeddingErrorCode::StorageFailed,
                "Could not install the verified embedding model.",
            )
        })?;
    Ok(())
}

async fn wait_cancelled(cancelled: &mut watch::Receiver<bool>) {
    while !*cancelled.borrow_and_update() {
        if cancelled.changed().await.is_err() {
            break;
        }
    }
}

fn prepare_inputs(
    model: &NativeEmbeddingModel,
    role: EmbedRole,
    inputs: &[String],
) -> Result<Vec<String>, NativeEmbeddingError> {
    if inputs.len() > MAX_INPUTS || inputs.iter().any(|input| input.len() > MAX_INPUT_BYTES) {
        return Err(error(
            NativeEmbeddingErrorCode::ContextExceeded,
            "The native embedding request is too large. Split it into smaller chunks.",
        ));
    }
    let prefix = match role {
        EmbedRole::Document => &model.document_prefix,
        EmbedRole::Query => &model.query_prefix,
    };
    Ok(inputs
        .iter()
        .map(|input| format!("{prefix}{input}"))
        .collect())
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RuntimeSession {
    owner_pid: u32,
    child_pid: u32,
    alias: String,
    socket_dir: PathBuf,
}

fn process_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        let Ok(pid) = libc::pid_t::try_from(pid) else {
            return true;
        };
        if pid <= 1 {
            return true;
        }
        // SAFETY: signal zero checks existence without sending a signal.
        unsafe {
            libc::kill(pid, 0) == 0
                || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
        }
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        true
    }
}

fn session_alias_matches(command: &str, alias: &str) -> bool {
    let words = command.split_whitespace().collect::<Vec<_>>();
    words.windows(2).any(|pair| pair == ["--alias", alias])
}

fn reap_orphaned_runtimes(sessions_dir: &Path) {
    if !cfg!(target_os = "macos") {
        return;
    }
    let Ok(entries) = std::fs::read_dir(sessions_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let Ok(record) = serde_json::from_slice::<RuntimeSession>(&bytes) else {
            continue;
        };
        if process_alive(record.owner_pid) {
            continue;
        }
        if process_alive(record.child_pid) {
            // The unguessable per-launch alias prevents an old PID record
            // from killing a different model server after PID reuse.
            let output = std::process::Command::new("/bin/ps")
                .env_clear()
                .args(["-p", &record.child_pid.to_string(), "-o", "command="])
                .output();
            let owned = output.is_ok_and(|output| {
                output.status.success()
                    && session_alias_matches(
                        &String::from_utf8_lossy(&output.stdout),
                        &record.alias,
                    )
            });
            if !owned {
                continue;
            }
            #[cfg(unix)]
            if let Ok(pid) = libc::pid_t::try_from(record.child_pid) {
                // SAFETY: validated, positive PID of this recorded runtime.
                if pid > 1 {
                    unsafe {
                        libc::kill(pid, libc::SIGKILL);
                    }
                }
            }
        }
        let safe_socket_dir = record.socket_dir.parent() == Some(Path::new("/tmp"))
            && record
                .socket_dir
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("gw-embed-"));
        if safe_socket_dir {
            let _ = std::fs::remove_dir_all(&record.socket_dir);
        }
        let _ = std::fs::remove_file(path);
    }
}

fn spawn_runtime(
    runtime_dir: &Path,
    sessions_dir: &Path,
    weights_path: &Path,
    model: &NativeEmbeddingModel,
) -> Result<RunningProcess, NativeEmbeddingError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // macOS sockaddr_un is short. A fixed /tmp parent keeps the socket
        // below that limit even when the user's app-data path is very long.
        let socket_dir = tempfile::Builder::new()
            .prefix("gw-embed-")
            .tempdir_in("/tmp")
            .map_err(|_| {
                error(
                    NativeEmbeddingErrorCode::LoadFailed,
                    "Could not create a private embedding runtime directory.",
                )
            })?;
        std::fs::set_permissions(socket_dir.path(), std::fs::Permissions::from_mode(0o700))
            .map_err(|_| {
                error(
                    NativeEmbeddingErrorCode::LoadFailed,
                    "Could not protect the embedding runtime directory.",
                )
            })?;
        let socket = socket_dir.path().join("runtime.sock");
        let key = uuid::Uuid::new_v4().simple().to_string();
        let alias = format!("glasswork-native-{}", uuid::Uuid::new_v4().simple());
        let mut headers = reqwest::header::HeaderMap::new();
        let mut authorization = reqwest::header::HeaderValue::from_str(&format!("Bearer {key}"))
            .map_err(|_| {
                error(
                    NativeEmbeddingErrorCode::LoadFailed,
                    "Could not initialize private runtime authentication.",
                )
            })?;
        authorization.set_sensitive(true);
        headers.insert(reqwest::header::AUTHORIZATION, authorization);
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .unix_socket(socket.as_path())
            .default_headers(headers)
            .connect_timeout(Duration::from_secs(2))
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|_| {
                error(
                    NativeEmbeddingErrorCode::LoadFailed,
                    "Could not initialize the private embedding client.",
                )
            })?;
        let mut command = std::process::Command::new(runtime_dir.join("llama-server"));
        command
            .env_clear()
            .env("LLAMA_API_KEY", key)
            .args(["--model"])
            .arg(weights_path)
            .args(["--host"])
            .arg(&socket)
            .args(["--alias", &alias])
            .args([
                "--offline",
                "--no-webui",
                "--no-agent",
                "--no-warmup",
                "--log-disable",
            ])
            .args(RUNTIME_SPACE_ARGS)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = command.spawn().map_err(|_| {
            error(
                NativeEmbeddingErrorCode::LoadFailed,
                "Could not start the bundled embedding runtime.",
            )
        })?;
        let session_record = sessions_dir.join(format!("{alias}.json"));
        let record = RuntimeSession {
            owner_pid: std::process::id(),
            child_pid: child.id(),
            alias,
            socket_dir: socket_dir.path().to_path_buf(),
        };
        let record_result = std::fs::create_dir_all(sessions_dir).and_then(|()| {
            let bytes = serde_json::to_vec(&record).map_err(std::io::Error::other)?;
            std::fs::write(&session_record, bytes)
        });
        if record_result.is_err() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error(
                NativeEmbeddingErrorCode::StorageFailed,
                "Could not record ownership of the native embedding runtime.",
            ));
        }
        Ok(RunningProcess {
            child,
            _socket_dir: socket_dir,
            client,
            model_id: model.stored_model_id.clone(),
            last_used: Instant::now(),
            session_record,
        })
    }
    #[cfg(not(unix))]
    {
        let _ = (runtime_dir, sessions_dir, weights_path, model);
        Err(error(
            NativeEmbeddingErrorCode::UnsupportedPlatform,
            "The native embedding runtime requires a supported Apple Silicon Mac.",
        ))
    }
}

async fn response_json(
    response: reqwest::Response,
) -> Result<serde_json::Value, NativeEmbeddingError> {
    if !response.status().is_success() {
        return Err(error(
            NativeEmbeddingErrorCode::LoadFailed,
            "The native embedding runtime rejected the request.",
        ));
    }
    let mut bytes = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| {
            error(
                NativeEmbeddingErrorCode::LoadFailed,
                "The native embedding runtime stopped responding.",
            )
        })?;
        if bytes.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
            return Err(error(
                NativeEmbeddingErrorCode::ShapeMismatch,
                "The native embedding response exceeded its size limit.",
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| {
        error(
            NativeEmbeddingErrorCode::ShapeMismatch,
            "The native embedding runtime returned invalid JSON.",
        )
    })
}

async fn infer(
    client: &reqwest::Client,
    model: &NativeEmbeddingModel,
    inputs: &[String],
) -> Result<Vec<Vec<f32>>, NativeEmbeddingError> {
    for input in inputs {
        let response = client
            .post("http://localhost/tokenize")
            .json(&serde_json::json!({"content":input,"add_special":true}))
            .send()
            .await
            .map_err(|_| {
                error(
                    NativeEmbeddingErrorCode::LoadFailed,
                    "Could not count native embedding input tokens.",
                )
            })?;
        let data = response_json(response).await?;
        let tokens = data["tokens"].as_array().ok_or_else(|| {
            error(
                NativeEmbeddingErrorCode::ShapeMismatch,
                "The native runtime returned an invalid token count.",
            )
        })?;
        if tokens.len() > model.context_tokens {
            return Err(error(NativeEmbeddingErrorCode::ContextExceeded, "This text exceeds the native embedder's 8192-token input limit. Split it into smaller chunks."));
        }
    }
    let response = client
        .post("http://localhost/v1/embeddings")
        .json(&serde_json::json!({"input":inputs}))
        .send()
        .await
        .map_err(|_| {
            error(
                NativeEmbeddingErrorCode::LoadFailed,
                "The native embedding runtime could not complete the request.",
            )
        })?;
    parse_vectors(
        &response_json(response).await?,
        inputs.len(),
        model.dimensions,
        model.stored_dimensions,
    )
}

fn parse_vectors(
    data: &serde_json::Value,
    count: usize,
    dimensions: usize,
    stored_dimensions: usize,
) -> Result<Vec<Vec<f32>>, NativeEmbeddingError> {
    let malformed = || {
        error(
            NativeEmbeddingErrorCode::ShapeMismatch,
            "The native runtime returned invalid embedding vectors.",
        )
    };
    let rows = data["data"].as_array().ok_or_else(malformed)?;
    if rows.len() != count || stored_dimensions == 0 || stored_dimensions > dimensions {
        return Err(malformed());
    }
    let mut seen = HashSet::new();
    let mut vectors = vec![Vec::new(); count];
    for row in rows {
        let index = row["index"]
            .as_u64()
            .and_then(|index| usize::try_from(index).ok())
            .filter(|index| *index < count)
            .ok_or_else(malformed)?;
        if !seen.insert(index) {
            return Err(malformed());
        }
        let values = row["embedding"]
            .as_array()
            .filter(|vector| vector.len() == dimensions)
            .ok_or_else(malformed)?;
        let mut vector = values
            .iter()
            .map(|value| {
                value
                    .as_f64()
                    .map(|value| value as f32)
                    .filter(|value| value.is_finite())
                    .ok_or_else(malformed)
            })
            .collect::<Result<Vec<_>, _>>()?;
        vector.truncate(stored_dimensions);
        let norm = vector
            .iter()
            .map(|value| f64::from(*value).powi(2))
            .sum::<f64>()
            .sqrt();
        if !norm.is_finite() || norm <= f64::EPSILON {
            return Err(malformed());
        }
        for value in &mut vector {
            *value = (f64::from(*value) / norm) as f32;
        }
        vectors[index] = vector;
    }
    Ok(vectors)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_contract_freezes_the_shipped_vector_space_arguments() {
        // Frozen expectation for the shipped v1 contract, not a second source
        // used to construct the process. A semantic argument change must add a
        // new contract instead of silently reusing existing stored vectors.
        assert_eq!(
            (RUNTIME_CONTRACT, RUNTIME_SPACE_ARGS),
            (
                "llama.cpp-b11475-mean-l2-v1",
                [
                    "--embeddings",
                    "--ctx-size",
                    "8192",
                    "--batch-size",
                    "8192",
                    "--ubatch-size",
                    "8192",
                    "--parallel",
                    "1",
                    "--n-gpu-layers",
                    "99",
                    "--pooling",
                    "mean",
                    "--embd-normalize",
                    "2",
                ]
                .as_slice(),
            )
        );
    }

    fn model() -> NativeEmbeddingModel {
        NativeEmbeddingModel {
            id: "embeddinggemma-2".into(),
            stored_model_id: "native:fixture".into(),
            choice_value: "local:embeddinggemma-2".into(),
            aliases: vec![],
            weights: NativeEmbeddingWeights {
                url: "https://example.invalid/pinned/model.gguf".into(),
                revision: "pinned".into(),
                bytes: 5,
                sha256: format!("{:x}", Sha256::digest(b"model")),
            },
            dimensions: 768,
            stored_dimensions: 768,
            context_tokens: 8192,
            query_prefix: "task: search result | query: ".into(),
            document_prefix: "title: none | text: ".into(),
            runtime_contract: RUNTIME_CONTRACT.into(),
        }
    }

    #[test]
    fn supported_platform_is_mac_arm64_at_least_13_3() {
        assert!(supported_version("macos", "aarch64", "13.3"));
        assert!(supported_version("macos", "aarch64", "15.7.7"));
        for (os, arch, version) in [
            ("macos", "aarch64", "13.2"),
            ("macos", "x86_64", "15.0"),
            ("linux", "aarch64", "20.0"),
            ("macos", "aarch64", "unknown"),
        ] {
            assert!(!supported_version(os, arch, version));
        }
    }

    #[test]
    fn native_embedding_wire_fields_and_tags_match_typescript() {
        // NATIVE EMBEDDING IPC LOCK: compare actual serialized Rust fields
        // with the TypeScript declarations consumed by the picker.
        let ts = include_str!("../../../src/lib/ipc/nativeEmbeddings.ts");
        let fields = |name: &str| {
            let start = format!("export interface {name} {{");
            let body = ts.split_once(&start).unwrap().1.split_once('}').unwrap().0;
            regex::Regex::new(r"(?m)^\s*(\w+):")
                .unwrap()
                .captures_iter(body)
                .map(|capture| capture[1].to_string())
                .collect::<std::collections::BTreeSet<_>>()
        };
        let status = NativeEmbeddingStatus {
            model_id: String::new(),
            state: NativeEmbeddingState::Ready,
            installed: true,
            supported: true,
            engine_available: true,
            downloaded_bytes: 0,
            total_bytes: 1,
            message: String::new(),
        };
        let progress = NativeEmbeddingProgress {
            model_id: String::new(),
            status: NativeEmbeddingProgressStatus::Completed,
            downloaded_bytes: 1,
            total_bytes: 1,
            progress: 1.0,
            message: String::new(),
        };
        for (name, value) in [
            (
                "NativeEmbeddingStatus",
                serde_json::to_value(status).unwrap(),
            ),
            (
                "NativeEmbeddingProgress",
                serde_json::to_value(progress).unwrap(),
            ),
            (
                "NativeEmbeddingError",
                serde_json::to_value(cancelled_error()).unwrap(),
            ),
        ] {
            let keys = value
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect::<std::collections::BTreeSet<_>>();
            assert_eq!(keys, fields(name), "{name} fields differ");
        }
        let states = [
            NativeEmbeddingState::UnsupportedPlatform,
            NativeEmbeddingState::RuntimeMissing,
            NativeEmbeddingState::NotInstalled,
            NativeEmbeddingState::Installing,
            NativeEmbeddingState::Ready,
            NativeEmbeddingState::Corrupt,
        ];
        let progress_states = [
            NativeEmbeddingProgressStatus::Downloading,
            NativeEmbeddingProgressStatus::Verifying,
            NativeEmbeddingProgressStatus::Completed,
            NativeEmbeddingProgressStatus::Cancelled,
            NativeEmbeddingProgressStatus::Failed,
        ];
        let source = include_str!("native_embeddings.rs");
        let quoted_tag = regex::Regex::new(r"'([^']+)'").unwrap();
        let enum_variant = regex::Regex::new(r"(?m)^\s*[A-Z]\w*,").unwrap();
        for (name, serialized, ts_body) in [
            (
                "NativeEmbeddingState",
                states
                    .iter()
                    .map(|value| {
                        serde_json::to_value(value)
                            .unwrap()
                            .as_str()
                            .unwrap()
                            .to_string()
                    })
                    .collect::<std::collections::BTreeSet<_>>(),
                ts.split_once("export type NativeEmbeddingState =")
                    .unwrap()
                    .1
                    .split_once(';')
                    .unwrap()
                    .0,
            ),
            (
                "NativeEmbeddingProgressStatus",
                progress_states
                    .iter()
                    .map(|value| {
                        serde_json::to_value(value)
                            .unwrap()
                            .as_str()
                            .unwrap()
                            .to_string()
                    })
                    .collect::<std::collections::BTreeSet<_>>(),
                ts.split_once("export interface NativeEmbeddingProgress {")
                    .unwrap()
                    .1
                    .split_once("status:")
                    .unwrap()
                    .1
                    .split_once(';')
                    .unwrap()
                    .0,
            ),
        ] {
            let expected = quoted_tag
                .captures_iter(ts_body)
                .map(|capture| capture[1].to_string())
                .collect::<std::collections::BTreeSet<_>>();
            assert_eq!(serialized, expected, "{name} tags differ");
            let enum_body = source
                .split_once(&format!("pub enum {name} {{"))
                .unwrap()
                .1
                .split_once('}')
                .unwrap()
                .0;
            let variants = enum_variant.find_iter(enum_body).count();
            assert_eq!(
                variants,
                serialized.len(),
                "every Rust variant must be locked"
            );
        }
        assert_eq!(
            serde_json::to_value(cancelled_error()).unwrap()["code"],
            "cancelled"
        );
    }

    #[test]
    fn catalog_rejects_path_escape_and_unpinned_runtime_contract() {
        let mut model = model();
        validate_model_spec(&model).unwrap();
        model.weights.revision = "../escape".into();
        assert!(validate_model_spec(&model).is_err());
        model.weights.revision = "pinned".into();
        model.runtime_contract = "latest".into();
        assert!(validate_model_spec(&model).is_err());
    }

    #[test]
    fn role_prefixes_preserve_the_entire_document_envelope() {
        let model = model();
        let inputs = vec!["Title: Report\nLocation: page 1\n\nEvidence".into()];
        assert_eq!(
            prepare_inputs(&model, EmbedRole::Document, &inputs).unwrap(),
            vec![format!("{}{text}", model.document_prefix, text = inputs[0])]
        );
        assert_eq!(
            prepare_inputs(&model, EmbedRole::Query, &inputs).unwrap(),
            vec![format!("{}{text}", model.query_prefix, text = inputs[0])]
        );
        assert!(prepare_inputs(
            &model,
            EmbedRole::Query,
            &vec![String::new(); MAX_INPUTS + 1]
        )
        .is_err());
    }

    #[test]
    fn vectors_are_indexed_truncated_and_normalized_strictly() {
        let data = serde_json::json!({"data":[{"index":1,"embedding":[0.0,3.0,4.0]},{"index":0,"embedding":[3.0,0.0,4.0]}]});
        assert_eq!(
            parse_vectors(&data, 2, 3, 2).unwrap(),
            vec![vec![1.0, 0.0], vec![0.0, 1.0]]
        );
        for data in [
            serde_json::json!({"data":[{"index":0,"embedding":[0,0,0]}]}),
            serde_json::json!({"data":[{"index":1,"embedding":[1,2,3]}]}),
            serde_json::json!({"data":[{"index":0,"embedding":[1,2]}]}),
            serde_json::json!({"data":[{"index":0,"embedding":[1,2,1e100]}]}),
        ] {
            assert_eq!(
                parse_vectors(&data, 1, 3, 3).unwrap_err().code,
                NativeEmbeddingErrorCode::ShapeMismatch
            );
        }
        assert!(parse_vectors(
            &serde_json::json!({"data":[{"index":0,"embedding":[1]},{"index":0,"embedding":[2]}]}),
            2,
            1,
            1
        )
        .is_err());
    }

    #[test]
    fn weights_require_both_exact_size_and_hash() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("model.gguf");
        let model = model();
        assert_eq!(
            verify_weights(&path, &model.weights).unwrap_err().code,
            NativeEmbeddingErrorCode::NotInstalled
        );
        std::fs::write(&path, b"model").unwrap();
        verify_weights(&path, &model.weights).unwrap();
        std::fs::write(&path, b"other").unwrap();
        assert_eq!(
            verify_weights(&path, &model.weights).unwrap_err().code,
            NativeEmbeddingErrorCode::CorruptModel
        );
        std::fs::write(&path, b"model!").unwrap();
        assert_eq!(
            verify_weights(&path, &model.weights).unwrap_err().code,
            NativeEmbeddingErrorCode::CorruptModel
        );
    }

    #[tokio::test]
    async fn same_size_corruption_becomes_reinstallable_until_verified_repair() {
        let directory = tempfile::tempdir().unwrap();
        let runtime = directory.path().join("runtime");
        std::fs::create_dir_all(&runtime).unwrap();
        std::fs::write(runtime.join("llama-server"), b"stub").unwrap();
        let manager = NativeEmbeddingManager::new(directory.path().into(), Some(runtime));
        let model = model();
        let path = manager.model_path(&model);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"other").unwrap();
        let initial = manager.model_status(&model).await.unwrap();
        assert!(
            initial.installed,
            "same-size presence cannot itself prove integrity"
        );
        assert_eq!(
            manager.verify_model_weights(&model).await.unwrap_err().code,
            NativeEmbeddingErrorCode::CorruptModel
        );
        let corrupted = manager.model_status(&model).await.unwrap();
        assert!(!corrupted.installed, "the picker must offer reinstallation");
        if platform_supported() {
            assert_eq!(corrupted.state, NativeEmbeddingState::Corrupt);
        }
        std::fs::write(&path, b"model").unwrap();
        assert!(!manager.model_status(&model).await.unwrap().installed);
        manager.verify_model_weights(&model).await.unwrap();
        assert!(manager.model_status(&model).await.unwrap().installed);
    }

    #[tokio::test]
    async fn cancellation_wakes_without_waiting_for_a_network_chunk() {
        let (cancel, mut cancelled) = watch::channel(false);
        let waiter = tokio::spawn(async move {
            wait_cancelled(&mut cancelled).await;
        });
        cancel.send(true).unwrap();
        tokio::time::timeout(Duration::from_millis(200), waiter)
            .await
            .unwrap()
            .unwrap();
    }

    #[test]
    fn partial_file_cleanup_preserves_existing_revisions() {
        let directory = tempfile::tempdir().unwrap();
        let old = directory.path().join("old.gguf");
        let partial = directory.path().join("download.partial");
        std::fs::write(&old, b"old").unwrap();
        std::fs::write(&partial, b"partial").unwrap();
        drop(PartialFile(partial.clone()));
        assert!(!partial.exists());
        assert_eq!(std::fs::read(old).unwrap(), b"old");
    }

    #[test]
    fn orphan_identity_requires_the_exact_per_launch_alias() {
        assert!(session_alias_matches(
            "llama-server --alias glasswork-native-abc --host /tmp/x.sock",
            "glasswork-native-abc"
        ));
        assert!(!session_alias_matches(
            "llama-server --alias glasswork-native-abcd",
            "glasswork-native-abc"
        ));
        assert!(!session_alias_matches(
            "llama-server --model glasswork-native-abc",
            "glasswork-native-abc"
        ));
    }

    #[cfg(unix)]
    fn install_stub_process(manager: &NativeEmbeddingManager) -> (u32, PathBuf, PathBuf) {
        let socket_dir = tempfile::tempdir().unwrap();
        let socket_path = socket_dir.path().to_path_buf();
        std::fs::create_dir_all(&manager.inner.sessions_dir).unwrap();
        let session_record = manager.inner.sessions_dir.join("stub.json");
        std::fs::write(&session_record, b"{}").unwrap();
        let child = std::process::Command::new("/bin/sleep")
            .arg("60")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        *manager.inner.running.lock() = Some(RunningProcess {
            child,
            _socket_dir: socket_dir,
            client: reqwest::Client::new(),
            model_id: "stub".into(),
            last_used: Instant::now(),
            session_record: session_record.clone(),
        });
        (pid, socket_path, session_record)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancelled_request_future_reaps_runtime_and_removes_ownership_files() {
        let directory = tempfile::tempdir().unwrap();
        let manager = NativeEmbeddingManager::new(directory.path().into(), None);
        let (pid, socket_path, session_record) = install_stub_process(&manager);
        let inner = Arc::clone(&manager.inner);
        let (started, ready) = tokio::sync::oneshot::channel();
        let request = tokio::spawn(async move {
            let _inference = inner.inference.lock().await;
            let _request = RuntimeRequestGuard {
                inner: Arc::clone(&inner),
                finished: false,
            };
            started.send(()).unwrap();
            std::future::pending::<()>().await;
        });
        ready.await.unwrap();
        assert!(process_alive(pid));
        request.abort();
        assert!(tokio::time::timeout(Duration::from_secs(2), request)
            .await
            .unwrap()
            .unwrap_err()
            .is_cancelled());
        assert!(manager.inner.running.lock().is_none());
        assert!(!process_alive(pid), "cancelled work must reap the child");
        assert!(!session_record.exists());
        assert!(!socket_path.exists());
        assert!(manager.inner.inference.try_lock().is_ok());
    }

    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn idle_shutdown_waits_for_inference_and_preserves_a_fresh_runtime() {
        let directory = tempfile::tempdir().unwrap();
        let manager = NativeEmbeddingManager::new(directory.path().into(), None);
        let (pid, socket_path, session_record) = install_stub_process(&manager);
        manager.inner.running.lock().as_mut().unwrap().last_used = Instant::now() - IDLE_SHUTDOWN;
        let inference = manager.inner.inference.lock().await;
        manager.schedule_idle_shutdown();
        tokio::task::yield_now().await;
        tokio::time::advance(IDLE_SHUTDOWN).await;
        tokio::task::yield_now().await;
        assert!(process_alive(pid), "an active inference owns the runtime");
        assert!(manager.inner.running.lock().is_some());

        // Completing that inference refreshes last_used before releasing the
        // lock. The waiting timer must recheck it instead of killing the child.
        manager.inner.running.lock().as_mut().unwrap().last_used = Instant::now();
        drop(inference);
        tokio::task::yield_now().await;
        assert!(process_alive(pid));
        assert!(manager.inner.running.lock().is_some());

        manager.inner.running.lock().as_mut().unwrap().last_used = Instant::now() - IDLE_SHUTDOWN;
        manager.schedule_idle_shutdown();
        tokio::task::yield_now().await;
        tokio::time::advance(IDLE_SHUTDOWN).await;
        tokio::task::yield_now().await;
        assert!(manager.inner.running.lock().is_none());
        assert!(
            !process_alive(pid),
            "an idle child must be killed and reaped"
        );
        assert!(!session_record.exists());
        assert!(!socket_path.exists());
    }

    async fn download_server(
        body: &'static [u8],
        advertised: usize,
        stall: bool,
    ) -> (
        String,
        tokio::task::JoinHandle<()>,
        tokio::sync::oneshot::Receiver<()>,
    ) {
        use tokio::io::AsyncReadExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (started, ready) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = [0_u8; 4096];
            let _ = socket.read(&mut buffer).await.unwrap();
            socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {advertised}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
            socket.write_all(body).await.unwrap();
            let _ = started.send(());
            if stall {
                std::future::pending::<()>().await;
            }
        });
        (format!("http://{address}/model"), task, ready)
    }

    #[tokio::test]
    async fn pinned_download_rejects_hash_and_size_before_atomic_install() {
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        for (body, advertised, success) in [
            (b"model".as_slice(), 5, true),
            (b"other".as_slice(), 5, false),
            (b"model!".as_slice(), 6, false),
        ] {
            let (url, server, _) = download_server(body, advertised, false).await;
            let directory = tempfile::tempdir().unwrap();
            let destination = directory.path().join("model.gguf");
            std::fs::write(&destination, b"old").unwrap();
            let mut model = model();
            model.weights.url = url;
            let (_cancel, mut cancelled) = watch::channel(false);
            let result = download_weights(
                &client,
                &model,
                &destination,
                &mut cancelled,
                &AtomicU64::new(0),
                &|_, _| {},
            )
            .await;
            assert_eq!(result.is_ok(), success);
            assert_eq!(
                std::fs::read(&destination).unwrap(),
                if success {
                    b"model".as_slice()
                } else {
                    b"old".as_slice()
                }
            );
            assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
            server.await.unwrap();
        }
    }

    #[tokio::test]
    async fn cancelling_a_stalled_download_removes_its_partial_file() {
        let (url, server, ready) = download_server(b"m", 5, true).await;
        let directory = tempfile::tempdir().unwrap();
        let destination = directory.path().join("model.gguf");
        let (cancel, mut cancelled) = watch::channel(false);
        let mut model = model();
        model.weights.url = url;
        let task = tokio::spawn(async move {
            let client = reqwest::Client::builder().no_proxy().build().unwrap();
            download_weights(
                &client,
                &model,
                &destination,
                &mut cancelled,
                &AtomicU64::new(0),
                &|_, _| {},
            )
            .await
        });
        ready.await.unwrap();
        cancel.send(true).unwrap();
        let error = tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(error.code, NativeEmbeddingErrorCode::Cancelled);
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
        server.abort();
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[tokio::test]
    #[ignore = "requires GR_NATIVE_TEST_RUNTIME_DIR and GR_NATIVE_TEST_MODEL_PATH"]
    async fn live_native_manager_uses_private_authenticated_socket_and_shuts_down() {
        let runtime = std::env::var_os("GR_NATIVE_TEST_RUNTIME_DIR").expect("runtime directory");
        let weights = std::env::var_os("GR_NATIVE_TEST_MODEL_PATH").expect("verified GGUF path");
        let directory = tempfile::tempdir().unwrap();
        let manager = NativeEmbeddingManager::new(directory.path().into(), Some(runtime.into()));
        let model = resolve_model("embeddinggemma-2").expect("native catalog entry");
        let path = manager.model_path(model);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(weights, &path).unwrap();
        let started = Instant::now();
        let vectors = manager
            .embed_texts(
                &model.id,
                EmbedRole::Query,
                &["How do model downloads work?".into()],
            )
            .await
            .unwrap();
        assert_eq!(vectors[0].len(), model.stored_dimensions);
        let norm = vectors[0]
            .iter()
            .map(|value| value * value)
            .sum::<f32>()
            .sqrt();
        assert!((norm - 1.0).abs() < 0.00001);
        let pid = manager.inner.running.lock().as_ref().unwrap().child.id();
        assert!(process_alive(pid));
        eprintln!(
            "Native manager first query including integrity/startup: {:?}",
            started.elapsed()
        );
        let overflow = manager
            .embed_texts(&model.id, EmbedRole::Query, &["test ".repeat(9000)])
            .await
            .unwrap_err();
        assert_eq!(overflow.code, NativeEmbeddingErrorCode::ContextExceeded);
        assert!(
            !process_alive(pid),
            "failed inference must release its runtime"
        );
        let corpus: serde_json::Value =
            serde_json::from_str(include_str!("../../evals/gr_semantic_retrieval.json")).unwrap();
        let document = &corpus["documents"][0];
        let input = format!(
            "Title: {}\nLocation: {}\n\n{}",
            document["title"].as_str().unwrap(),
            document["locator"].as_str().unwrap(),
            document["content"].as_str().unwrap()
        );
        let batch_started = Instant::now();
        let batch = manager
            .embed_texts(&model.id, EmbedRole::Document, &vec![input; 48])
            .await
            .unwrap();
        assert_eq!(batch.len(), 48);
        assert!(batch
            .iter()
            .all(|vector| vector.len() == model.stored_dimensions));
        assert!(batch.windows(2).all(|pair| pair[0]
            .iter()
            .zip(&pair[1])
            .all(|(left, right)| (left - right).abs() < 0.00001)));
        let pid = manager.inner.running.lock().as_ref().unwrap().child.id();
        assert!(
            process_alive(pid),
            "inference recovers after rejected input"
        );
        eprintln!(
            "Native manager 48 production-sized documents: {:?}",
            batch_started.elapsed()
        );
        manager.shutdown();
        assert!(!process_alive(pid));
        assert!(manager.inner.running.lock().is_none());
        assert_eq!(
            std::fs::read_dir(&manager.inner.sessions_dir)
                .unwrap()
                .count(),
            0
        );
    }
}
