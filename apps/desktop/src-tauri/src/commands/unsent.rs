//! Text the user had not sent when GlassWork restarted to finish an update.
//!
//! One file, written just before that restart and removed when the page next
//! starts and takes it back. A file rather than the page's own storage, which
//! the webview may still be writing when the process ends. The content is the
//! page's: nothing here reads it, and no agent sees it until the user sends it.

use crate::storage::db::app_data_dir;
use crate::utils::atomic_file::write_file_atomically;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const FILE: &str = "unsent-after-update.json";

fn file() -> Result<PathBuf, String> {
    app_data_dir()
        .map(|directory| directory.join(FILE))
        .ok_or_else(|| "GlassWork's data folder is unavailable".to_string())
}

#[tauri::command]
pub async fn unsent_save(content: String) -> Result<(), String> {
    write_file_atomically(&file()?, content.as_bytes())
}

/// The saved text, once: this removes it.
#[tauri::command]
pub async fn unsent_take() -> Result<Option<String>, String> {
    take(&file()?)
}

fn take(path: &Path) -> Result<Option<String>, String> {
    let content = match std::fs::read_to_string(path) {
        Ok(content) => content,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("Could not read the unsent messages: {error}")),
    };
    // Left in place, it would come back at every start.
    std::fs::remove_file(path)
        .map_err(|error| format!("Could not clear the unsent messages: {error}"))?;
    Ok(Some(content))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_text_comes_back_once() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(FILE);
        assert_eq!(take(&path), Ok(None));

        write_file_atomically(&path, "first".as_bytes()).unwrap();
        write_file_atomically(&path, "naïve 日本語".as_bytes()).unwrap();
        assert_eq!(take(&path), Ok(Some("naïve 日本語".to_string())));
        assert_eq!(take(&path), Ok(None));
    }
}
