//! IPC for the content-addressed attachment store (`storage::attachment_blobs`).
//!
//! `put` runs at send time from the composer: the bytes already cross IPC for
//! `agent_start`, so one more invoke per send is cheap and never leaves an
//! orphan for a chip the user removed before sending. `read` serves
//! transcript thumbnails and edit-restore after a restart.

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde::{Deserialize, Serialize};

use crate::storage::attachment_blobs;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentStorePutRequest {
    pub data_base64: String,
    pub mime: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentStorePutResponse {
    pub attachment_id: String,
    pub path: String,
    pub mime: String,
    pub size_bytes: u64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentStoreReadRequest {
    pub attachment_id: String,
}

#[tauri::command]
pub async fn attachment_store_put(
    request: AttachmentStorePutRequest,
) -> Result<AttachmentStorePutResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let bytes = STANDARD
            .decode(request.data_base64.as_bytes())
            .map_err(|error| format!("attachment is not valid base64: {error}"))?;
        let stored = attachment_blobs::put(&bytes, &request.mime)?;
        Ok(AttachmentStorePutResponse {
            attachment_id: stored.id,
            path: stored.path.to_string_lossy().to_string(),
            mime: stored.mime,
            size_bytes: stored.size_bytes,
        })
    })
    .await
    .map_err(|error| format!("attachment store worker failed: {error}"))?
}

/// Raw bytes, not JSON — the same shape as `glass_pdf_render_page`. The
/// caller already knows the media type from the message metadata (and it
/// is recoverable from the id's extension), so nothing else travels.
#[tauri::command]
pub async fn attachment_store_read(
    request: AttachmentStoreReadRequest,
) -> Result<tauri::ipc::Response, String> {
    let (bytes, _mime) = tauri::async_runtime::spawn_blocking(move || {
        attachment_blobs::read(&request.attachment_id)
    })
    .await
    .map_err(|error| format!("attachment store worker failed: {error}"))??;
    Ok(tauri::ipc::Response::new(bytes))
}

/// The clipboard's image as base64 PNG, or `None` when it holds none. The
/// composer asks for it when a paste reaches the page as an empty file
/// list: WKWebView hands the page PNG, JPEG, GIF and TIFF clipboard images
/// but not HEIC, the format of photos copied from Photos or an iPhone.
/// macOS converts any clipboard image to TIFF on request, and AppKit
/// re-encodes that as PNG. Always `None` off macOS, where the webviews hand
/// pasted images over themselves.
#[tauri::command]
pub async fn attachment_clipboard_image() -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(|| clipboard_image_png().map(|png| STANDARD.encode(png)))
        .await
        .map_err(|error| format!("clipboard worker failed: {error}"))
}

#[cfg(target_os = "macos")]
fn clipboard_image_png() -> Option<Vec<u8>> {
    use objc2_app_kit::{NSPasteboard, NSPasteboardTypeTIFF};

    // SAFETY: NSPasteboardTypeTIFF is an immutable AppKit constant.
    let tiff = NSPasteboard::generalPasteboard().dataForType(unsafe { NSPasteboardTypeTIFF })?;
    png_from_tiff(&tiff)
}

#[cfg(target_os = "macos")]
fn png_from_tiff(tiff: &objc2_foundation::NSData) -> Option<Vec<u8>> {
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep};
    use objc2_foundation::NSDictionary;

    let rep = NSBitmapImageRep::imageRepWithData(tiff)?;
    // SAFETY: an empty dictionary is a valid property list for any type.
    let png = unsafe {
        rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }?;
    Some(png.to_vec())
}

#[cfg(not(target_os = "macos"))]
fn clipboard_image_png() -> Option<Vec<u8>> {
    None
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use objc2_foundation::NSData;

    /// A 2x1 PNG round-trips through AppKit's TIFF, the shape the
    /// clipboard hands over, and comes back as a PNG of the same size.
    #[test]
    fn a_clipboard_tiff_becomes_a_png() {
        let mut source = Vec::new();
        image::RgbaImage::from_pixel(2, 1, image::Rgba([10, 200, 30, 255]))
            .write_to(
                &mut std::io::Cursor::new(&mut source),
                image::ImageFormat::Png,
            )
            .expect("encode source png");
        let rep = objc2_app_kit::NSBitmapImageRep::imageRepWithData(&NSData::with_bytes(&source))
            .expect("AppKit decodes the png");
        let tiff = rep.TIFFRepresentation().expect("AppKit writes a tiff");

        let png = png_from_tiff(&tiff).expect("tiff converts to png");
        let decoded =
            image::load_from_memory_with_format(&png, image::ImageFormat::Png).expect("valid png");
        assert_eq!((decoded.width(), decoded.height()), (2, 1));
    }
}
