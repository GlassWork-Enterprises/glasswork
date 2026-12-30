//! GlassWork's side of the GlassSheet engine (`src/spreadsheet/`): what needs
//! the agent's tools or the Tauri window. Shipped engine code never imports this
//! module (`tests/glasssheet_boundary_locks.rs`).

mod events;
mod script;

pub(crate) use events::{
    emit_cells_updated, emit_model_restored, emit_pending_reconcile, warm_session_and_emit,
};
pub(crate) use script::run_script;
