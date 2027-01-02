pub mod atomic_file;
pub mod http;

pub use atomic_file::{commit_sibling_temp_file, write_file_atomically};

/// The host clock as an ISO-8601 UTC timestamp with second precision — what
/// document cores that have no clock of their own are handed.
pub fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}
pub use http::shared_http_client;

/// Where tools put the temporary outputs they make for the model to look
/// at (render previews, Office-to-PDF conversions): a `glasswork` folder in
/// the system temp directory. A run reads it without asking
/// (`FileSandbox::grant_read`), so a preview path a tool hands back can be
/// inspected; the rest of the temp directory, which other apps share, asks.
pub fn tool_temp_dir() -> std::path::PathBuf {
    std::env::temp_dir().join(crate::identity::TEMP_FOLDER)
}

/// What a user reads when macOS refuses a file read with EPERM. Its privacy
/// controls (Files and Folders, Full Disk Access) refuse that way; a file's
/// own permissions answer EACCES instead. macOS charges the request to the
/// app that launched the process, so a dev build started from a terminal or
/// another app needs that app allowed, not GlassWork. The pane is named
/// without its path, which differs before macOS 13. Like an `io::Error`'s
/// own text it ends without a period, so callers can append a sentence.
#[cfg(target_os = "macos")]
const MACOS_BLOCKED_READ: &str = "macOS blocked access to this file or folder. Allow GlassWork \
     (or the app that launched it) under Files and Folders or Full Disk Access in macOS privacy \
     settings, then try again";

/// The reason a file read failed, in words a user can act on. Every error but
/// a macOS EPERM keeps its own text: "Operation not permitted (os error 1)"
/// names neither the cause nor the way out.
pub fn describe_read_error(error: &std::io::Error) -> String {
    #[cfg(target_os = "macos")]
    if error.raw_os_error() == Some(libc::EPERM) {
        return MACOS_BLOCKED_READ.to_string();
    }
    error.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Error;

    #[cfg(target_os = "macos")]
    #[test]
    fn a_macos_eperm_names_the_privacy_setting_that_lifts_it() {
        let described = describe_read_error(&Error::from_raw_os_error(libc::EPERM));
        assert_eq!(described, MACOS_BLOCKED_READ);
        assert!(described.contains("Files and Folders or Full Disk Access"));
    }

    #[test]
    fn other_read_errors_keep_their_own_text() {
        for code in [libc::EACCES, libc::ENOENT, libc::EIO] {
            let error = Error::from_raw_os_error(code);
            assert_eq!(describe_read_error(&error), error.to_string());
        }
    }
}
