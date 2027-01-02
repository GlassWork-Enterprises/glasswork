//! The routines scheduler loop.
//!
//! One background task, spawned at app setup: every tick it asks storage
//! which routines are due, records a fire for each, and emits a
//! `routines:due` event. The frontend listener submits the routine's
//! prompt through the normal Workroom run path — execution stays in a
//! visible thread with approvals, traces, and outputs (the Glass Box
//! promise), so this module never runs an agent itself.
//!
//! Missed-while-closed schedules fire on the first tick after launch
//! (storage marks them `catch_up`), because `due` is simply
//! `next_run_at <= now`. The app must be running for a routine to fire —
//! stated in the Routines UI rather than papered over.

use crate::storage::routines as store;
use serde::Serialize;
use tauri::{AppHandle, Emitter};

const TICK_SECS: u64 = 30;

/// Whether the Routines feature ships at all.
///
/// This MIRRORS `PRODUCT_AVAILABILITY.routinesUi` in
/// `apps/desktop/src/lib/productAvailability.ts`, and the ROUTINES
/// AVAILABILITY LOCK in `tests/contract_locks.rs` keeps the two equal. It has
/// to exist on this side because the scheduler is a Rust background task: with
/// the flag known only to the frontend, turning the UI off hid the dialog
/// while this loop kept firing saved routines as real agent runs — unattended
/// work with no way for anyone to see, edit or stop it, which is exactly the
/// hidden automation AGENTS.md rules out. Flip both together.
///
/// Before this is ever true: a routine must get the person's clear yes before
/// it runs on their ChatGPT plan (provider `chatgpt`). OpenAI's terms ask for
/// consent to background use. Nothing here asks for it yet.
pub(crate) const ROUTINES_ENABLED: bool = false;

/// Payload of the `routines:due` event.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineDuePayload {
    pub run_id: String,
    pub routine_id: String,
    pub name: String,
    pub prompt: String,
    /// Workroom mode the frontend submits this run in ('work' or 'code').
    /// Carried on the payload so the fire path never has to guess.
    pub mode: String,
    pub project_id: Option<String>,
    pub catch_up: bool,
}

pub fn spawn_scheduler(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut ticker = tokio::time::interval(std::time::Duration::from_secs(TICK_SECS));
        // Skip missed ticks instead of bursting after a long suspend; the
        // catch-up flag on the fire itself records the lateness.
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            tick(&app);
        }
    });
}

fn tick(app: &AppHandle) {
    let now = chrono::Utc::now().timestamp();
    let due = match store::due(now) {
        Ok(due) => due,
        Err(e) => {
            tracing::warn!("Routine scheduler could not query due routines: {e}");
            return;
        }
    };
    for routine in due {
        match store::mark_fired(&routine, now) {
            Ok(run) => emit_due(app, &routine, &run),
            Err(e) => tracing::warn!("Routine '{}' failed to fire: {e}", routine.name),
        }
    }
}

/// Fire one routine immediately (the "Run now" button), outside its
/// schedule. Advances `next_run_at` the same way a scheduled fire does.
pub fn fire_now(
    app: &AppHandle,
    routine_id: &str,
) -> Result<store::RoutineRun, Box<dyn std::error::Error + Send + Sync>> {
    let routine =
        store::get(routine_id)?.ok_or_else(|| format!("Unknown routine '{routine_id}'"))?;
    let run = store::mark_fired(&routine, chrono::Utc::now().timestamp())?;
    emit_due(app, &routine, &run);
    Ok(run)
}

fn emit_due(app: &AppHandle, routine: &store::Routine, run: &store::RoutineRun) {
    let payload = RoutineDuePayload {
        run_id: run.id.clone(),
        routine_id: routine.id.clone(),
        name: routine.name.clone(),
        prompt: routine.prompt.clone(),
        mode: routine.mode.clone(),
        project_id: routine.project_id.clone(),
        catch_up: run.catch_up,
    };
    if let Err(e) = app.emit("routines:due", &payload) {
        tracing::warn!("Could not emit routines:due for '{}': {e}", routine.name);
    }
}
