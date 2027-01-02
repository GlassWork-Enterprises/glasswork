//! IPC for Connect OpenRouter. No answer carries the key: the window learns
//! only that one was saved, and asks `has_api_key` like for any other.

use crate::openrouter::{shared, ConnectError};
use tauri::AppHandle;
use tauri_plugin_shell::ShellExt;

/// Opens the browser and answers when the attempt has ended: `true` once a
/// key is saved, `false` when it was cancelled, which is not a failure.
#[tauri::command]
pub async fn openrouter_connect(app: AppHandle) -> Result<bool, String> {
    let browser = app.clone();
    // As in `commands::chatgpt`: its error would quote the address.
    #[allow(deprecated)]
    let open_browser = move |url: &str| {
        browser
            .shell()
            .open(url.to_string(), None)
            .map_err(|_| ConnectError::NoBrowser)
    };
    let ended = shared().connect(open_browser).await;
    if !matches!(ended, Err(ConnectError::Cancelled | ConnectError::TimedOut)) {
        super::chatgpt::come_forward(&app);
    }
    match ended {
        Ok(()) => Ok(true),
        Err(ConnectError::Cancelled) => Ok(false),
        Err(error) => Err(error.to_string()),
    }
}

#[tauri::command]
pub async fn openrouter_cancel_connect() -> Result<(), String> {
    shared().cancel();
    Ok(())
}
