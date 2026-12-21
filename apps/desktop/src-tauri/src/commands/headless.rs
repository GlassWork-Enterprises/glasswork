//! The user's answer to the one-time Chromium download prompt
//! (`headless::chromium`, PRIV-01). Charts and PDF printing need the pinned
//! browser; nothing downloads until this command runs.

use crate::headless::ChromiumStatus;

/// Allow the pinned Chromium download for this launch and start it. Returns
/// the browser status after the request: `notInstalled` while the download
/// starts, `ready` when a browser was already there.
#[tauri::command]
pub fn chromium_allow_download() -> ChromiumStatus {
    crate::headless::chromium::allow_download()
}
