//! IPC for the ChatGPT plan row in Settings > Models and the model picker.
//! No answer carries a token (`chatgpt::session::Status`).

use crate::chatgpt::{shared, ModelList, SignInError, SignedOut, Status};
use tauri::{AppHandle, Manager};
use tauri_plugin_shell::ShellExt;

#[tauri::command]
pub async fn chatgpt_status() -> Result<Status, String> {
    shared().status().await.map_err(|error| error.to_string())
}

/// Opens the browser and answers when the sign-in has ended either way. A
/// cancelled one answers with the unchanged status: it is not a failure.
#[tauri::command]
pub async fn chatgpt_sign_in(app: AppHandle) -> Result<Status, String> {
    let browser = app.clone();
    // As for connectors (`commands::mcp`): the browser-open path the app
    // already grants. Its error would quote the address, so it is dropped.
    #[allow(deprecated)]
    let open_browser = move |url: &str| {
        browser
            .shell()
            .open(url.to_string(), None)
            .map_err(|_| SignInError::NoBrowser)
    };
    let ended = shared().sign_in(open_browser).await;
    if !matches!(ended, Err(SignInError::Cancelled | SignInError::TimedOut)) {
        come_forward(&app);
    }
    match ended {
        Err(SignInError::Cancelled) => chatgpt_status().await,
        ended => ended.map_err(|error| error.to_string()),
    }
}

/// The browser has answered: bring the window back over it. Focus alone does
/// nothing for a window that is hidden or minimized.
pub(super) fn come_forward(app: &AppHandle) {
    crate::keep_working::bring_back(app);
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

#[tauri::command]
pub async fn chatgpt_cancel_sign_in() -> Result<(), String> {
    shared().cancel_sign_in();
    Ok(())
}

#[tauri::command]
pub async fn chatgpt_sign_out() -> Result<SignedOut, String> {
    shared().sign_out().await
}

#[tauri::command]
pub async fn chatgpt_models() -> Result<ModelList, String> {
    Ok(shared().models().await)
}
