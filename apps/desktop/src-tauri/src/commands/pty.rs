use serde::{Deserialize, Serialize};
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, Emitter, State};

use crate::pty::{OutputView, PtyManager, PtyStatus, ShellRequest};

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct PtyStatusEvent {
    session_id: String,
    status: PtyStatus,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PtyReconnectRequest {
    session_id: String,
    /// Made by the web view, which acknowledges and detaches with it.
    view_id: String,
    working_directory: Option<String>,
    cols: Option<u16>,
    rows: Option<u16>,
    scrollback_lines: Option<usize>,
}

/// Ensure a PTY exists for a session, and send its output to `output`,
/// starting with a snapshot of its screen and history.
/// Returns "existing" if the PTY was already alive, "created" if a new one was spawned.
#[tauri::command]
pub async fn pty_reconnect(
    app: AppHandle,
    request: PtyReconnectRequest,
    output: Channel<InvokeResponseBody>,
    pty_manager: State<'_, PtyManager>,
) -> Result<String, String> {
    let view = OutputView {
        id: request.view_id,
        channel: output,
        cols: request.cols.unwrap_or(80),
        rows: request.rows.unwrap_or(24),
        scrollback_lines: request.scrollback_lines.unwrap_or(crate::pty::MAX_LINES),
    };
    let session_id = request.session_id.clone();
    let created = pty_manager
        .reconnect(&request.session_id, view, || {
            let cwd = crate::pty::resolve_working_directory(request.working_directory.as_deref())?;
            Ok(ShellRequest {
                command: crate::pty::shell_command(&cwd),
                on_status: Box::new(move |status| {
                    let session_id = session_id.clone();
                    let _ = app.emit("pty:status", PtyStatusEvent { session_id, status });
                }),
            })
        })
        .map_err(|e| format!("Failed to reconnect PTY: {}", e))?;
    Ok(if created { "created" } else { "existing" }.to_string())
}

/// The view has parsed `bytes` more bytes of output.
#[tauri::command]
pub async fn pty_ack(
    session_id: String,
    view_id: String,
    bytes: usize,
    pty_manager: State<'_, PtyManager>,
) -> Result<(), String> {
    pty_manager.acknowledge(&session_id, &view_id, bytes);
    Ok(())
}

/// The view is gone. Its shell keeps running, unread.
#[tauri::command]
pub async fn pty_detach(
    session_id: String,
    view_id: String,
    pty_manager: State<'_, PtyManager>,
) -> Result<(), String> {
    pty_manager.detach(&session_id, &view_id);
    Ok(())
}

#[tauri::command]
pub async fn pty_write(
    session_id: String,
    data: String,
    pty_manager: State<'_, PtyManager>,
) -> Result<(), String> {
    // A program that ignores its input blocks the write, and each key typed at
    // it blocks another. Left on the async workers, those would stop every
    // command in the app.
    tokio::task::block_in_place(|| pty_manager.write(&session_id, data.as_bytes()))
        .map_err(|e| format!("Failed to write to PTY: {}", e))
}

#[tauri::command]
pub async fn pty_resize(
    session_id: String,
    cols: u16,
    rows: u16,
    pty_manager: State<'_, PtyManager>,
) -> Result<(), String> {
    pty_manager
        .resize(&session_id, cols, rows)
        .map_err(|e| format!("Failed to resize PTY: {}", e))
}
