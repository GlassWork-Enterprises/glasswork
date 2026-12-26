//! The user's side of the programs a Code run left running: what the thread
//! lists, their output, and stopping them.

use crate::managed_programs::{ProgramManager, ProgramView, StopCause};
use serde::Deserialize;
use std::sync::Arc;
use tauri::State;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgramRequest {
    pub thread_id: String,
    pub id: String,
}

#[tauri::command]
pub async fn programs_list(
    thread_id: String,
    programs: State<'_, Arc<ProgramManager>>,
) -> Result<Vec<ProgramView>, String> {
    Ok(programs.list(&thread_id))
}

/// What a session that crashed left running, in any thread.
#[tauri::command]
pub async fn programs_left_over(
    programs: State<'_, Arc<ProgramManager>>,
) -> Result<Vec<ProgramView>, String> {
    Ok(programs.left_over())
}

#[tauri::command]
pub async fn program_output(
    request: ProgramRequest,
    programs: State<'_, Arc<ProgramManager>>,
) -> Result<String, String> {
    programs.output(&request.thread_id, &request.id)
}

#[tauri::command]
pub async fn program_stop(
    request: ProgramRequest,
    programs: State<'_, Arc<ProgramManager>>,
) -> Result<ProgramView, String> {
    let programs = programs.inner().clone();
    tokio::task::spawn_blocking(move || {
        programs.stop(&request.thread_id, &request.id, StopCause::User)
    })
    .await
    .map_err(|error| format!("The program could not be stopped: {error}"))?
}

#[tauri::command]
pub async fn program_dismiss(
    request: ProgramRequest,
    programs: State<'_, Arc<ProgramManager>>,
) -> Result<(), String> {
    programs.dismiss(&request.thread_id, &request.id)
}
