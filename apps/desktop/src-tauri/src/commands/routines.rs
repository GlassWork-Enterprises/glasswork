//! Tauri commands for Routines (recurring agent runs).
//!
//! Thin layer over `storage::routines` plus the scheduler's `fire_now`.
//! The frontend reports run progress back through `routine_run_update` as
//! it starts/finishes the actual Workroom run.
//!
//! This is where a routine's Workroom mode is checked: storage stores what
//! it is handed, so an unsupported mode has to be refused before it is
//! written (see `validated_mode`).

use crate::storage::routines::{self, Routine, RoutineRun};
use serde::Deserialize;
use tauri::AppHandle;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineUpsertInput {
    pub id: Option<String>,
    pub name: String,
    pub prompt: String,
    /// Workroom mode the routine runs in; see `validated_mode`.
    pub mode: String,
    pub project_id: Option<String>,
    pub cron_expr: String,
    pub enabled: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineRunUpdateInput {
    pub run_id: String,
    pub status: String,
    pub detail: Option<String>,
    pub session_id: Option<String>,
}

#[tauri::command]
pub async fn routines_list() -> Result<Vec<Routine>, String> {
    routines::list().map_err(|e| e.to_string())
}

/// Only `work` and `code` are meaningful for an unattended run: Plan mode
/// produces a plan nobody reads, and Grounded Research launches through a
/// different service that never sees a routine. Reject anything else here,
/// at the boundary, rather than storing a mode the fire path cannot honor.
fn validated_mode(mode: &str) -> Result<&str, String> {
    if routines::ROUTINE_MODES.contains(&mode) {
        Ok(mode)
    } else {
        Err(format!(
            "Unknown routine mode '{mode}'. A routine runs in 'work' or 'code'."
        ))
    }
}

#[tauri::command]
pub async fn routine_upsert(input: RoutineUpsertInput) -> Result<Routine, String> {
    let mode = validated_mode(&input.mode)?;
    routines::upsert(
        input.id,
        &input.name,
        &input.prompt,
        mode,
        input.project_id.as_deref(),
        &input.cron_expr,
        input.enabled,
        chrono::Utc::now().timestamp(),
    )
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn routine_delete(id: String) -> Result<(), String> {
    routines::delete(&id).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn routine_run_now(app: AppHandle, id: String) -> Result<RoutineRun, String> {
    crate::routines::fire_now(&app, &id).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn routine_runs_list(
    routine_id: Option<String>,
    limit: Option<u32>,
) -> Result<Vec<RoutineRun>, String> {
    routines::list_runs(routine_id.as_deref(), limit.unwrap_or(50).min(200))
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn routine_run_update(input: RoutineRunUpdateInput) -> Result<(), String> {
    routines::update_run(
        &input.run_id,
        &input.status,
        input.detail.as_deref(),
        input.session_id.as_deref(),
    )
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_work_and_code_are_accepted_as_routine_modes() {
        assert_eq!(validated_mode("work"), Ok("work"));
        assert_eq!(validated_mode("code"), Ok("code"));
    }

    #[test]
    fn other_workroom_modes_are_rejected_with_a_clear_error() {
        // Plan mode would produce a plan nobody reads; Grounded Research
        // launches through its own service. Neither may be stored.
        for mode in ["plan", "grounded_research", "auto", ""] {
            let error = validated_mode(mode).expect_err("mode must be rejected");
            assert!(
                error.contains("Unknown routine mode") && error.contains("'work' or 'code'"),
                "error should name the mode and the allowed set, got: {error}"
            );
        }
    }
}
