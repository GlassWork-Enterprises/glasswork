use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct WorkbenchImageReadRequest {
    pub path: String,
}

/// Original bytes after the signature, header-dimension and decode-limit
/// checks. The webview decodes the pixels and reports an image it cannot
/// display; only import pays for a host-side full decode.
#[tauri::command]
pub async fn workbench_image_read(
    request: WorkbenchImageReadRequest,
) -> Result<tauri::ipc::Response, String> {
    let image = tauri::async_runtime::spawn_blocking(move || {
        crate::image_preview::read(&request.path, crate::image_preview::ImageCheck::Header)
    })
    .await
    .map_err(|error| format!("Image preview worker failed: {error}"))??;
    Ok(tauri::ipc::Response::new(image.bytes))
}
