//! What the page asks about work that goes on with the window closed.

use crate::keep_working::{may_leave, KeepWorking, Leaving};
use std::sync::Arc;
use tauri::{AppHandle, State};

/// Whether this computer can keep working with the window closed, so whether
/// Settings shows the switch.
#[tauri::command]
pub async fn keep_working_supported(keep: State<'_, Arc<KeepWorking>>) -> Result<bool, String> {
    Ok(keep.supported())
}

/// Ask before the restart that finishes an update stops work. True when the
/// app may restart.
#[tauri::command]
pub async fn keep_working_may_restart(app: AppHandle) -> Result<bool, String> {
    let (answer, answered) = tokio::sync::oneshot::channel();
    may_leave(&app, Leaving::Restart, move |restart| {
        let _ = answer.send(restart);
    });
    Ok(answered.await.unwrap_or(false))
}
