//! What the page asks about work that goes on with the window closed.

use crate::keep_working::{KeepWorking, Work};
use serde::Serialize;
use std::sync::Arc;
use tauri::{AppHandle, State};

/// Whether this computer can keep working with the window closed, so whether
/// Settings shows the switch.
#[tauri::command]
pub async fn keep_working_supported(keep: State<'_, Arc<KeepWorking>>) -> Result<bool, String> {
    Ok(keep.supported())
}

/// What a restart would stop.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkGoingOn {
    /// Live agent runs, those waiting for approval included.
    pub runs: usize,
    /// Programs the Code agent left running, and those in a terminal.
    pub programs: usize,
}

/// What goes on now, on every platform, for the question before the restart
/// that finishes an update.
#[tauri::command]
pub async fn keep_working_now(app: AppHandle) -> Result<WorkGoingOn, String> {
    let work = Work::now(&app);
    Ok(WorkGoingOn {
        runs: work.runs(),
        programs: work.running_programs(),
    })
}
