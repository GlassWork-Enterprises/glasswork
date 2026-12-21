//! Host boundary for explicit native model installation and status.
use crate::llm::native_embeddings::{
    self, NativeEmbeddingError, NativeEmbeddingManager, NativeEmbeddingStatus,
};
use serde::Deserialize;
use tauri::{AppHandle, Emitter, State};

pub const PROGRESS_EVENT: &str = "native-embedding:progress";

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeEmbeddingModelRequest {
    model_id: String,
}

#[tauri::command]
pub async fn native_embedding_status(
    manager: State<'_, NativeEmbeddingManager>,
) -> Result<Vec<NativeEmbeddingStatus>, NativeEmbeddingError> {
    let mut statuses = Vec::new();
    for model in native_embeddings::models() {
        statuses.push(manager.status(&model.id).await?);
    }
    Ok(statuses)
}

#[tauri::command]
pub async fn native_embedding_install(
    app: AppHandle,
    manager: State<'_, NativeEmbeddingManager>,
    request: NativeEmbeddingModelRequest,
) -> Result<NativeEmbeddingStatus, NativeEmbeddingError> {
    manager
        .install(&request.model_id, move |progress| {
            if let Err(error) = app.emit(PROGRESS_EVENT, progress) {
                tracing::warn!("Could not emit native embedding download progress: {error}");
            }
        })
        .await
}

#[tauri::command]
pub fn native_embedding_install_cancel(
    manager: State<'_, NativeEmbeddingManager>,
    request: NativeEmbeddingModelRequest,
) -> Result<(), NativeEmbeddingError> {
    manager.cancel_install(&request.model_id)
}
