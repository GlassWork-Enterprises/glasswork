//! Packaged-app smoke-IPC support (Tests suite 5, Windows gate).
//!
//! When CI launches the installed build with `GLASSWORK_SMOKE_IPC=1`
//! (scripts/windows-package-smoke.ps1, scripts/unix-package-smoke.sh), the
//! frontend drives its real command chains (src/lib/smokeIpc.ts) through
//! the live webview bridge and reports the echoed values, a line each,
//! through `smoke_ipc_write_marker`. Outside that mode both
//! commands are inert: the marker write hard-refuses so the webview
//! never gains a file write in normal operation.

use tauri::{AppHandle, Manager};

/// Fixed marker file name under app-data. The smoke script asserts on
/// this exact path; callers never supply a path.
const MARKER_FILE_NAME: &str = "smoke-ipc-marker.txt";

/// Marker payloads are one sentinel or one error line — anything larger
/// is a misuse of the escape hatch.
const MARKER_MAX_BYTES: usize = 4096;

/// True iff the packaged smoke launched us with `GLASSWORK_SMOKE_IPC=1`.
pub(crate) fn smoke_ipc_enabled() -> bool {
    flag_enables_smoke_ipc(std::env::var("GLASSWORK_SMOKE_IPC").ok().as_deref())
}

fn flag_enables_smoke_ipc(value: Option<&str>) -> bool {
    value == Some("1")
}

fn validate_marker_content(content: &str) -> Result<(), String> {
    if content.len() > MARKER_MAX_BYTES {
        return Err(format!(
            "Smoke marker content is {} bytes; the cap is {MARKER_MAX_BYTES}.",
            content.len()
        ));
    }
    Ok(())
}

#[tauri::command]
pub fn smoke_ipc_requested() -> bool {
    smoke_ipc_enabled()
}

#[tauri::command]
pub fn smoke_ipc_write_marker(app: AppHandle, content: String) -> Result<(), String> {
    if !smoke_ipc_enabled() {
        return Err(
            "smoke_ipc_write_marker is only available when the app was launched with GLASSWORK_SMOKE_IPC=1."
                .to_string(),
        );
    }
    validate_marker_content(&content)?;
    let app_data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| format!("Could not resolve the app-data directory: {error}"))?;
    std::fs::create_dir_all(&app_data_dir)
        .map_err(|error| format!("Could not create the app-data directory: {error}"))?;
    let marker_path = app_data_dir.join(MARKER_FILE_NAME);
    std::fs::write(&marker_path, content).map_err(|error| {
        format!(
            "Could not write the smoke marker at {}: {error}",
            marker_path.display()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // The env-reading wrapper stays untested here: env vars are
    // process-global and the lib tests run in parallel.
    #[test]
    fn only_the_literal_one_enables_smoke_ipc() {
        assert!(flag_enables_smoke_ipc(Some("1")));
        assert!(!flag_enables_smoke_ipc(Some("0")));
        assert!(!flag_enables_smoke_ipc(Some("true")));
        assert!(!flag_enables_smoke_ipc(Some("")));
        assert!(!flag_enables_smoke_ipc(None));
    }

    #[test]
    fn marker_content_is_capped() {
        assert!(validate_marker_content("SMOKE_IPC_OK_1754900000000").is_ok());
        assert!(validate_marker_content(&"x".repeat(MARKER_MAX_BYTES)).is_ok());
        assert!(validate_marker_content(&"x".repeat(MARKER_MAX_BYTES + 1)).is_err());
    }
}
