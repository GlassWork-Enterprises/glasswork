use parking_lot::Mutex;
use std::sync::Arc;
use tauri::{AppHandle, State};

use crate::pty::PtyManager;

/// Ensure a PTY exists for a session.
/// Returns "existing" if the PTY was already alive, "created" if a new one was spawned.
#[tauri::command]
pub async fn pty_reconnect(
    app: AppHandle,
    session_id: String,
    working_directory: Option<String>,
    cols: Option<u16>,
    rows: Option<u16>,
    pty_manager: State<'_, Arc<Mutex<PtyManager>>>,
) -> Result<String, String> {
    let mut manager = pty_manager.lock();

    if manager.has_live_session(&session_id) {
        return Ok("existing".to_string());
    }

    let cwd = crate::pty::resolve_working_directory(working_directory.as_deref())?;

    manager
        .create_session(
            &session_id,
            &cwd,
            cols.unwrap_or(80),
            rows.unwrap_or(24),
            app,
        )
        .map(|_| "created".to_string())
        .map_err(|e| format!("Failed to reconnect PTY: {}", e))
}

#[tauri::command]
pub async fn pty_write(
    session_id: String,
    data: String,
    pty_manager: State<'_, Arc<Mutex<PtyManager>>>,
) -> Result<(), String> {
    let manager = pty_manager.lock();
    manager
        .write(&session_id, data.as_bytes())
        .map_err(|e| format!("Failed to write to PTY: {}", e))
}

#[tauri::command]
pub async fn pty_resize(
    session_id: String,
    cols: u16,
    rows: u16,
    pty_manager: State<'_, Arc<Mutex<PtyManager>>>,
) -> Result<(), String> {
    let manager = pty_manager.lock();
    manager
        .resize(&session_id, cols, rows)
        .map_err(|e| format!("Failed to resize PTY: {}", e))
}
