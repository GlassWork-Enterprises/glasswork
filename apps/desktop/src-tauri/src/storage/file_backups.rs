//! Copies of the user's files, taken before GlassWork replaces them.
//!
//! Spreadsheet exports keep theirs per model, agent text edits per file.
//! Both live under `app_data/artifacts`, in folders only the user can open.

use super::artifact_versions::{publish_artifact_with, ArtifactPublication};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// Copies kept per file an agent's text edits replace.
const COPIES_PER_TEXT_FILE: usize = 10;

/// Copy `source` into `dir` and return the copy's path. At most `keep`
/// copies stay in `dir`: the newest, and the very first, which holds the
/// file as it was before GlassWork wrote to it. A caller about to replace
/// `source` must stop when this fails.
pub(crate) fn keep_copy(source: &Path, dir: &Path, keep: usize) -> Result<PathBuf, String> {
    super::run_results::create_private_dir(dir).map_err(|error| {
        format!(
            "could not create the backup directory {}: {error}",
            dir.display()
        )
    })?;
    let filename = source
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("file");
    // Fractional seconds, so names sort in the order the copies were taken.
    // Modified times do not: macOS and Windows copies keep the source's.
    let timestamp = chrono::Utc::now().format("%Y%m%dT%H%M%S%.6fZ");
    let candidate = dir.join(format!(
        "{timestamp}_{}_{filename}",
        uuid::Uuid::new_v4().simple()
    ));
    let (copy, ()) =
        publish_artifact_with(&candidate, ArtifactPublication::NewVersion, |staging| {
            std::fs::copy(source, staging)
                .map(|_| ())
                .map_err(|error| error.to_string())
        })
        .map_err(|error| {
            format!(
                "could not back up '{}' to {}: {error}",
                source.display(),
                candidate.display()
            )
        })?;
    prune(dir, keep);
    Ok(copy)
}

/// [`keep_copy`] for a text file an agent is about to replace, in
/// `app_data/artifacts/text-file-backups/<hash of the file's path>`.
pub(crate) fn keep_text_file_copy(source: &Path) -> Result<PathBuf, String> {
    let root = text_file_backup_root()
        .ok_or("could not back it up, because the app data folder is not available")?;
    let key = format!("{:x}", Sha256::digest(source.to_string_lossy().as_bytes()));
    keep_copy(source, &root.join(&key[..16]), COPIES_PER_TEXT_FILE)
}

fn text_file_backup_root() -> Option<PathBuf> {
    let app_data_dir = super::db::app_data_dir();
    #[cfg(test)]
    let app_data_dir = app_data_dir.or_else(super::run_results::test_app_data_dir::current);
    app_data_dir.map(|dir| dir.join("artifacts").join("text-file-backups"))
}

/// Drop the copies beyond `keep`, sparing the first and the newest. Removal
/// failures only warn, like the database backup pruner.
fn prune(dir: &Path, keep: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut copies: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        // Other concurrent writers may still own staging files here.
        .filter(|entry| {
            !entry
                .file_name()
                .to_string_lossy()
                .starts_with(".glasswork-")
        })
        .map(|entry| entry.path())
        .collect();
    copies.sort();
    let excess = copies.len().saturating_sub(keep);
    for path in copies.into_iter().skip(1).take(excess) {
        if let Err(error) = std::fs::remove_file(&path) {
            tracing::warn!("Failed to prune file backup {path:?}: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_match_the_source_and_the_first_and_newest_stay() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("notes.md");
        let backups = dir.path().join("backups");
        let mut copies = Vec::new();
        for version in 0..6 {
            let text = format!("version {version}\r\n");
            std::fs::write(&source, &text).unwrap();
            // Copies can carry the source's modified time, which a restored
            // file sets back. Rotation must not follow it.
            let modified = std::time::UNIX_EPOCH
                + std::time::Duration::from_secs(1_700_000_000 - version * 1_000);
            std::fs::File::options()
                .write(true)
                .open(&source)
                .unwrap()
                .set_modified(modified)
                .unwrap();
            let copy = keep_copy(&source, &backups, 3).unwrap();
            assert_eq!(std::fs::read_to_string(&copy).unwrap(), text);
            assert!(copy.to_string_lossy().ends_with("_notes.md"), "{copy:?}");
            copies.push(copy);
        }
        let kept: Vec<bool> = copies.iter().map(|copy| copy.exists()).collect();
        assert_eq!(kept, [true, false, false, false, true, true]);
    }

    #[cfg(unix)]
    #[test]
    fn a_copy_is_as_private_as_its_source_and_its_folder_is_the_users_alone() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("private.txt");
        std::fs::write(&source, "private").unwrap();
        std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o600)).unwrap();
        let backups = dir.path().join("backups");
        let copy = keep_copy(&source, &backups, 3).unwrap();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&copy), 0o600);
        assert_eq!(mode(&backups), 0o700);
    }

    #[test]
    fn two_files_with_one_name_keep_their_copies_apart() {
        let dir = tempfile::tempdir().unwrap();
        let _app_data = crate::storage::run_results::test_app_data_dir::set(dir.path());
        let folders = ["a", "b"].map(|folder| {
            let source = dir.path().join(folder).join("notes.md");
            std::fs::create_dir_all(source.parent().unwrap()).unwrap();
            std::fs::write(&source, folder).unwrap();
            let copy = keep_text_file_copy(&source).unwrap();
            assert_eq!(std::fs::read_to_string(&copy).unwrap(), folder);
            copy.parent().unwrap().to_path_buf()
        });
        assert_ne!(folders[0], folders[1]);
        assert!(folders[0].starts_with(dir.path().join("artifacts").join("text-file-backups")));
    }
}
