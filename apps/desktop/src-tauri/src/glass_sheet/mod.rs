//! GlassWork's side of the GlassSheet engine (`src/spreadsheet/`): what needs
//! the agent's tools or the Tauri window. Shipped engine code never imports this
//! module (`tests/glasssheet_boundary_locks.rs`).

mod script;

pub(crate) use script::run_script;
