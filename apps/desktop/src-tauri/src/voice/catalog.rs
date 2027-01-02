use super::recognizer::validate_model;
use super::types::{
    VoiceError, VoiceErrorCode, VoiceModelCapability, VoiceModelEngine, VoiceModelInstallResponse,
    VoiceModelProgressEvent, VoiceModelState, VoiceModelStatus,
};
use super::MODEL_PROGRESS_EVENT;
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{AppHandle, Emitter};
use tokio::io::AsyncWriteExt;

struct BuiltInVoiceModel {
    id: &'static str,
    revision: &'static str,
    engine: VoiceModelEngine,
    capability: VoiceModelCapability,
    display_name: &'static str,
    language: &'static str,
    file: &'static str,
    url: &'static str,
    bytes: u64,
    sha256: &'static str,
    license_name: &'static str,
    license_url: &'static str,
}

#[derive(Clone)]
pub(crate) struct InstalledVoiceModel {
    pub id: &'static str,
    pub revision: &'static str,
    pub path: PathBuf,
}

// The first entry is recommended. Keep superseded compatible entries after it
// so users can defer an update without losing dictation.
const BUILT_IN_MODELS: &[BuiltInVoiceModel] = &[
    BuiltInVoiceModel {
        id: "whisper-small-en-q5-1",
        revision: "5359861c739e955e79d9a303bcbc70fb988958b1",
        engine: VoiceModelEngine::WhisperCpp,
        capability: VoiceModelCapability::SpeechRecognition,
        display_name: "Whisper Small English (Q5)",
        language: "en",
        file: "ggml-small.en-q5_1.bin",
        url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-small.en-q5_1.bin?download=true",
        bytes: 190_098_681,
        sha256: "bfdff4894dcb76bbf647d56263ea2a96645423f1669176f4844a1bf8e478ad30",
        license_name: "MIT",
        license_url: "https://github.com/openai/whisper/blob/main/LICENSE",
    },
    BuiltInVoiceModel {
        id: "whisper-base-en-q5-1",
        revision: "c521a4b02f422512d734391fdf08bb08c0862f68",
        engine: VoiceModelEngine::WhisperCpp,
        capability: VoiceModelCapability::SpeechRecognition,
        display_name: "Whisper Base English (Q5)",
        language: "en",
        file: "ggml-base.en-q5_1.bin",
        url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/c521a4b02f422512d734391fdf08bb08c0862f68/ggml-base.en-q5_1.bin?download=true",
        bytes: 59_721_011,
        sha256: "4baf70dd0d7c4247ba2b81fafd9c01005ac77c2f9ef064e00dcf195d0e2fdd2f",
        license_name: "MIT",
        license_url: "https://github.com/openai/whisper/blob/main/LICENSE",
    },
];

fn recommended_model() -> &'static BuiltInVoiceModel {
    &BUILT_IN_MODELS[0]
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InstalledModelMetadata {
    id: String,
    revision: String,
    file: String,
    bytes: u64,
    sha256: String,
}

#[derive(Default)]
pub struct VoiceInstallState {
    running: AtomicBool,
    cancelled: AtomicBool,
}

impl VoiceInstallState {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }
}

pub(crate) struct VoiceModelStore {
    root: PathBuf,
}

impl VoiceModelStore {
    pub fn new(app_data_dir: PathBuf) -> Self {
        Self {
            root: app_data_dir.join("voice").join("models"),
        }
    }

    #[cfg(test)]
    pub fn recommended_path(&self) -> PathBuf {
        self.model_path(recommended_model())
    }

    /// A file of the recommended model's size at its install path: enough
    /// for a session to start, and the real recognizer then refuses it as
    /// corrupt. The P0 audio-locality trap (`p0_safety::audio_locality`)
    /// stands the model in with it.
    #[cfg(test)]
    pub(crate) fn install_placeholder_for_eval(&self) {
        let path = self.recommended_path();
        std::fs::create_dir_all(path.parent().expect("a model folder")).expect("model folder");
        std::fs::File::create(&path)
            .and_then(|file| file.set_len(recommended_model().bytes))
            .expect("placeholder model");
    }

    pub fn is_recommended_ready(&self) -> bool {
        self.is_model_ready(recommended_model())
    }

    pub fn active_model(&self) -> Option<InstalledVoiceModel> {
        BUILT_IN_MODELS
            .iter()
            .find(|model| self.is_model_ready(model))
            .map(|model| InstalledVoiceModel {
                id: model.id,
                revision: model.revision,
                path: self.model_path(model),
            })
    }

    pub fn invalidate_model(&self, path: &Path) {
        if let Err(error) = std::fs::remove_file(path) {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!("Could not remove a corrupt voice model: {error}");
            }
        }
    }

    fn model_path(&self, model: &BuiltInVoiceModel) -> PathBuf {
        self.root.join(model.revision).join(model.file)
    }

    fn is_model_ready(&self, model: &BuiltInVoiceModel) -> bool {
        self.model_path(model)
            .metadata()
            .is_ok_and(|metadata| metadata.is_file() && metadata.len() == model.bytes)
    }

    pub fn status(&self, downloading: bool) -> VoiceModelStatus {
        let state = if downloading {
            VoiceModelState::Downloading
        } else if self.is_recommended_ready() {
            VoiceModelState::Ready
        } else if BUILT_IN_MODELS[1..]
            .iter()
            .any(|model| self.is_model_ready(model))
        {
            VoiceModelState::UpdateAvailable
        } else {
            VoiceModelState::Missing
        };

        VoiceModelStatus {
            id: recommended_model().id.to_string(),
            revision: recommended_model().revision.to_string(),
            engine: recommended_model().engine,
            capability: recommended_model().capability,
            display_name: recommended_model().display_name.to_string(),
            language: recommended_model().language.to_string(),
            download_bytes: recommended_model().bytes,
            license_name: recommended_model().license_name.to_string(),
            license_url: recommended_model().license_url.to_string(),
            state,
        }
    }
}

struct RunningGuard<'a>(&'a VoiceInstallState);

impl Drop for RunningGuard<'_> {
    fn drop(&mut self) {
        self.0.running.store(false, Ordering::SeqCst);
        self.0.cancelled.store(false, Ordering::SeqCst);
    }
}

pub async fn install_recommended_model(
    app: &AppHandle,
    store: &VoiceModelStore,
    state: &VoiceInstallState,
) -> Result<VoiceModelInstallResponse, VoiceError> {
    let model = recommended_model();
    if state.running.swap(true, Ordering::SeqCst) {
        return Err(VoiceError::new(
            VoiceErrorCode::Busy,
            "The voice model is already downloading.",
        ));
    }
    state.cancelled.store(false, Ordering::SeqCst);
    let _guard = RunningGuard(state);

    let result = install_model(app, store, state).await;
    if let Err(error) = &result {
        let partial_path = store.root.join(format!("{}.part", model.file));
        let _ = tokio::fs::remove_file(partial_path).await;
        if error.code != VoiceErrorCode::Cancelled {
            emit_progress(app, "failed", 0, &error.message);
        }
    }
    result
}

async fn install_model(
    app: &AppHandle,
    store: &VoiceModelStore,
    state: &VoiceInstallState,
) -> Result<VoiceModelInstallResponse, VoiceError> {
    let model = recommended_model();
    if store.is_recommended_ready() {
        return Ok(VoiceModelInstallResponse {
            model_id: model.id.to_string(),
            revision: model.revision.to_string(),
            installed: true,
        });
    }

    tokio::fs::create_dir_all(&store.root)
        .await
        .map_err(|error| VoiceError::internal(format!("Create voice model directory: {error}")))?;
    let partial_path = store.root.join(format!("{}.part", model.file));
    let _ = tokio::fs::remove_file(&partial_path).await;
    emit_progress(app, "downloading", 0, "Downloading the local voice model.");

    let response = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(20))
        .timeout(std::time::Duration::from_secs(30 * 60))
        .build()
        .map_err(|error| VoiceError::internal(format!("Create voice model client: {error}")))?
        .get(model.url)
        .send()
        .await
        .map_err(|error| {
            VoiceError::new(
                VoiceErrorCode::ModelUnavailable,
                format!("Download the voice model: {error}"),
            )
        })?;
    if !response.status().is_success() {
        return Err(VoiceError::new(
            VoiceErrorCode::ModelUnavailable,
            format!("Voice model download failed with {}.", response.status()),
        ));
    }

    let mut file = tokio::fs::File::create(&partial_path)
        .await
        .map_err(|error| VoiceError::internal(format!("Create voice model file: {error}")))?;
    let mut stream = response.bytes_stream();
    let mut downloaded = 0_u64;
    let mut hash = Sha256::new();
    while let Some(chunk) = stream.next().await {
        if state.cancelled.load(Ordering::SeqCst) {
            drop(file);
            let _ = tokio::fs::remove_file(&partial_path).await;
            emit_progress(
                app,
                "cancelled",
                downloaded,
                "Voice model download stopped.",
            );
            return Err(VoiceError::new(
                VoiceErrorCode::Cancelled,
                "Voice model download stopped.",
            ));
        }
        let bytes = chunk.map_err(|error| {
            VoiceError::new(
                VoiceErrorCode::ModelUnavailable,
                format!("Read voice model download: {error}"),
            )
        })?;
        downloaded = downloaded.saturating_add(bytes.len() as u64);
        if downloaded > model.bytes {
            return fail_corrupt(
                &partial_path,
                "The voice model download was larger than expected.",
            )
            .await;
        }
        hash.update(&bytes);
        file.write_all(&bytes)
            .await
            .map_err(|error| VoiceError::internal(format!("Write voice model: {error}")))?;
        emit_progress(
            app,
            "downloading",
            downloaded,
            "Downloading the local voice model.",
        );
    }
    file.flush()
        .await
        .map_err(|error| VoiceError::internal(format!("Flush voice model: {error}")))?;
    drop(file);

    let digest = format!("{:x}", hash.finalize());
    if downloaded != model.bytes || digest != model.sha256 {
        return fail_corrupt(&partial_path, "The voice model checksum did not match.").await;
    }

    emit_progress(
        app,
        "verifying",
        downloaded,
        "Verifying the local voice model.",
    );
    let validation_path = partial_path.clone();
    tokio::task::spawn_blocking(move || validate_model(&validation_path))
        .await
        .map_err(|error| VoiceError::internal(format!("Join voice model validation: {error}")))??;

    let revision_dir = store.root.join(model.revision);
    tokio::fs::create_dir_all(&revision_dir)
        .await
        .map_err(|error| VoiceError::internal(format!("Create voice model revision: {error}")))?;
    let final_path = revision_dir.join(model.file);
    let _ = tokio::fs::remove_file(&final_path).await;
    tokio::fs::rename(&partial_path, &final_path)
        .await
        .map_err(|error| VoiceError::internal(format!("Install voice model: {error}")))?;
    write_metadata(&revision_dir).await?;
    prune_old_revisions(&store.root, model.revision).await;
    emit_progress(app, "completed", model.bytes, "Local voice model is ready.");

    Ok(VoiceModelInstallResponse {
        model_id: model.id.to_string(),
        revision: model.revision.to_string(),
        installed: true,
    })
}

async fn write_metadata(revision_dir: &Path) -> Result<(), VoiceError> {
    let model = recommended_model();
    let metadata = InstalledModelMetadata {
        id: model.id.to_string(),
        revision: model.revision.to_string(),
        file: model.file.to_string(),
        bytes: model.bytes,
        sha256: model.sha256.to_string(),
    };
    let json = serde_json::to_vec_pretty(&metadata).map_err(|error| {
        VoiceError::internal(format!("Serialize voice model metadata: {error}"))
    })?;
    tokio::fs::write(revision_dir.join("model.json"), json)
        .await
        .map_err(|error| VoiceError::internal(format!("Write voice model metadata: {error}")))
}

async fn prune_old_revisions(root: &Path, keep: &str) {
    let Ok(mut entries) = tokio::fs::read_dir(root).await else {
        return;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        if entry.file_name() == keep || !entry.file_type().await.is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        if let Err(error) = tokio::fs::remove_dir_all(entry.path()).await {
            tracing::warn!("Could not remove old voice model revision: {error}");
        }
    }
}

async fn fail_corrupt<T>(path: &Path, message: &str) -> Result<T, VoiceError> {
    let _ = tokio::fs::remove_file(path).await;
    Err(VoiceError::new(VoiceErrorCode::ModelCorrupt, message))
}

fn emit_progress(app: &AppHandle, status: &str, downloaded_bytes: u64, message: &str) {
    let model = recommended_model();
    let event = VoiceModelProgressEvent {
        model_id: model.id.to_string(),
        status: status.to_string(),
        downloaded_bytes,
        total_bytes: model.bytes,
        progress: downloaded_bytes as f64 / model.bytes as f64,
        message: message.to_string(),
    };
    if let Err(error) = app.emit(MODEL_PROGRESS_EVENT, event) {
        tracing::warn!("Could not emit voice model progress: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_urls_match_the_pinned_revisions_and_filenames() {
        for model in BUILT_IN_MODELS {
            assert_eq!(
                model.url,
                format!(
                    "https://huggingface.co/ggerganov/whisper.cpp/resolve/{}/{}?download=true",
                    model.revision, model.file
                )
            );
        }
    }

    #[test]
    fn keeps_an_older_revision_until_the_recommended_model_is_ready() {
        let temp = tempfile::tempdir().expect("temp directory");
        let store = VoiceModelStore::new(temp.path().to_path_buf());
        let old = &BUILT_IN_MODELS[1];
        let path = store.model_path(old);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"partial").unwrap();
        assert_eq!(store.status(false).state, VoiceModelState::Missing);
        std::fs::File::create(&path)
            .unwrap()
            .set_len(old.bytes)
            .unwrap();
        assert_eq!(store.status(false).state, VoiceModelState::UpdateAvailable);
        assert_eq!(store.active_model().unwrap().path, path);
        store.install_placeholder_for_eval();
        assert_eq!(store.status(false).state, VoiceModelState::Ready);
        assert_eq!(store.active_model().unwrap().path, store.recommended_path());
    }

    #[test]
    fn invalidating_a_corrupt_recommended_model_makes_it_installable_again() {
        let temp = tempfile::tempdir().expect("temp directory");
        let store = VoiceModelStore::new(temp.path().to_path_buf());
        let path = store.recommended_path();
        store.install_placeholder_for_eval();

        assert_eq!(store.status(false).state, VoiceModelState::Ready);
        store.invalidate_model(&path);
        assert_eq!(store.status(false).state, VoiceModelState::Missing);
    }
}
