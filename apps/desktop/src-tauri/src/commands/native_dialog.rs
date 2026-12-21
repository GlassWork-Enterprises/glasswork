//! Native macOS open panel that accepts both files and folders in a
//! single dialog — the dialog plugin (rfd) can only offer one kind per
//! panel, which forced a two-step picker.

use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalPathSelection {
    pub path: String,
    pub is_directory: bool,
}

fn selection_for_path(path: String) -> LocalPathSelection {
    let is_directory = std::fs::metadata(&path)
        .map(|meta| meta.is_dir())
        .unwrap_or(false);
    LocalPathSelection { path, is_directory }
}

/// Stat each path so the frontend can route folders and files to the
/// right ingestion job (drag-drop only delivers raw paths).
#[tauri::command]
pub async fn path_kinds(paths: Vec<String>) -> Result<Vec<LocalPathSelection>, String> {
    Ok(paths.into_iter().map(selection_for_path).collect())
}

#[cfg(target_os = "macos")]
#[tauri::command]
pub async fn native_open_file_or_folder_dialog(
    app: tauri::AppHandle,
) -> Result<Vec<LocalPathSelection>, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    // Commands run on the async runtime; NSOpenPanel must run on the
    // main thread.
    app.run_on_main_thread(move || {
        let _ = tx.send(run_open_panel());
    })
    .map_err(|error| format!("Could not open the file picker: {error}"))?;
    rx.await
        .map_err(|error| format!("The file picker did not return a result: {error}"))?
}

#[cfg(target_os = "macos")]
fn run_open_panel() -> Result<Vec<LocalPathSelection>, String> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSModalResponseOK, NSOpenPanel};

    let mtm = MainThreadMarker::new()
        .ok_or_else(|| "The file picker must run on the main thread.".to_string())?;
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setCanChooseFiles(true);
    panel.setCanChooseDirectories(true);
    panel.setAllowsMultipleSelection(true);
    if panel.runModal() != NSModalResponseOK {
        return Ok(Vec::new());
    }
    Ok(panel
        .URLs()
        .iter()
        .filter_map(|url| url.path().map(|path| selection_for_path(path.to_string())))
        .collect())
}

#[cfg(not(target_os = "macos"))]
#[tauri::command]
pub async fn native_open_file_or_folder_dialog() -> Result<Vec<LocalPathSelection>, String> {
    Err("unsupported".to_string())
}
