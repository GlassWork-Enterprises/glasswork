//! Plain-text macOS pasteboard access for explicit spreadsheet copy/cut and paste.
use serde::Serialize;

#[derive(Serialize)]
pub struct ClipboardRead {
    owned: bool,
    text: Option<String>,
}

#[cfg(target_os = "macos")]
async fn appkit<T: Send + 'static>(
    window: tauri::WebviewWindow,
    action: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    if window.label() != "main" && super::workbench_window::editor_session(window.label()).is_none()
    {
        return Err("Spreadsheet clipboard is only available in GlassWork editors.".into());
    }
    let (tx, rx) = tokio::sync::oneshot::channel();
    window
        .run_on_main_thread(move || {
            let _ = tx.send(action());
        })
        .map_err(|_| "Could not access the spreadsheet clipboard.".to_string())?;
    rx.await
        .map_err(|_| "Could not access the spreadsheet clipboard.".into())
}

#[cfg(target_os = "macos")]
#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn spreadsheet_clipboard_generation(
    window: tauri::WebviewWindow,
) -> Result<String, String> {
    appkit(window, || {
        objc2_app_kit::NSPasteboard::generalPasteboard()
            .changeCount()
            .to_string()
    })
    .await
}

#[cfg(target_os = "macos")]
#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn spreadsheet_clipboard_write(
    window: tauri::WebviewWindow,
    text: String,
    expected_generation: String,
) -> Result<Option<String>, String> {
    use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
    use objc2_foundation::{NSArray, NSString};

    appkit(window, move || {
        let board = NSPasteboard::generalPasteboard();
        // The asynchronous grid capture may have been superseded externally.
        if board.changeCount().to_string() != expected_generation {
            return None;
        }
        // SAFETY: the AppKit type is immutable and we supply no lazy owner.
        let string_type = unsafe { NSPasteboardTypeString };
        let generation =
            unsafe { board.declareTypes_owner(&NSArray::from_slice(&[string_type]), None) };
        if !board.setString_forType(&NSString::from_str(&text), string_type)
            || board.changeCount() != generation
        {
            return None;
        }
        Some(generation.to_string())
    })
    .await
}

#[cfg(target_os = "macos")]
#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn spreadsheet_clipboard_read(
    window: tauri::WebviewWindow,
    owned_generation: Option<String>,
) -> Result<ClipboardRead, String> {
    use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};

    appkit(window, move || {
        let board = NSPasteboard::generalPasteboard();
        let generation = board.changeCount();
        if owned_generation.as_deref() == Some(generation.to_string().as_str()) {
            return ClipboardRead {
                owned: true,
                text: None,
            };
        }
        // Only read external text on explicit paste. Never treat a partial,
        // changing snapshot as owned, or paste it over the user's selection.
        let text = board.stringForType(unsafe { NSPasteboardTypeString });
        let text = text
            .filter(|_| generation == board.changeCount())
            .map(|value| value.to_string());
        ClipboardRead { owned: false, text }
    })
    .await
}

#[cfg(not(target_os = "macos"))]
#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub fn spreadsheet_clipboard_generation() -> Option<String> {
    None
}

#[cfg(not(target_os = "macos"))]
#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub fn spreadsheet_clipboard_write() -> Option<String> {
    None
}

#[cfg(not(target_os = "macos"))]
#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub fn spreadsheet_clipboard_read() -> ClipboardRead {
    ClipboardRead {
        owned: false,
        text: None,
    }
}
