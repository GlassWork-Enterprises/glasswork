use std::io::{self, Write};
use std::path::Path;

/// Atomically commit a completed sibling temporary file at `destination`.
///
/// `std::fs::rename` replaces an existing destination on Unix, but Windows
/// rejects the same operation. All document writers use this contract so a
/// successful export has identical replacement semantics on every supported
/// desktop platform and a failed write never truncates the prior document.
pub fn commit_sibling_temp_file(temp: &Path, destination: &Path) -> io::Result<()> {
    ensure_sibling_paths(temp, destination)?;

    #[cfg(feature = "eval-runner")]
    crate::desktop_eval::checkpoint(
        "file_staged",
        destination,
        serde_json::json!({"stagedPath":temp}),
    );
    #[cfg(windows)]
    let result = commit_sibling_temp_file_windows(temp, destination);
    #[cfg(not(windows))]
    let result = std::fs::rename(temp, destination);
    #[cfg(feature = "eval-runner")]
    if result.is_ok() {
        crate::desktop_eval::checkpoint(
            "file_published",
            destination,
            serde_json::json!({"stagedPath":temp}),
        );
    }
    result
}

/// Write `bytes` to `path` through a sibling temp file and commit it, so a
/// crash never leaves a half-written document behind and a failed write
/// never truncates the prior one. Errors are host-facing strings.
pub fn write_file_atomically(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let destination = absolute_destination(path).map_err(|error| error.to_string())?;
    let temp = prepare_file(&destination, bytes)
        .map_err(|error| format!("Could not write file: {error}"))?
        .into_temp_path();
    commit_sibling_temp_file(&temp, &destination)
        .map_err(|error| format!("Could not place output: {error}"))
}

/// `write_file_atomically` for a private store: owner-only (0600) from the
/// first byte, whatever mode the file it replaces had.
/// The synced payload and atomic rename protect readers during process
/// failure. We do not promise persistence across power loss. A directory
/// sync error after publication cannot be reported as an uncommitted write.
pub(crate) fn write_private_file_atomically(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let destination = absolute_destination(path)?;
    let parent = destination
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Output path has no parent"))?;
    // tempfile creates 0600 files unless told otherwise.
    let mut temp = tempfile::Builder::new()
        .prefix(".glasswork-")
        .tempfile_in(parent)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    commit_sibling_temp_file(&temp.into_temp_path(), &destination)
}

/// Atomically create a new file without replacing an existing destination.
/// The complete payload is staged beside the destination, then published
/// with `persist_noclobber`, so a failed or cancelled producer cannot leave a
/// partial final file and a concurrent creator cannot be overwritten.
pub fn write_new_file_atomically(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let destination = absolute_destination(path).map_err(|error| error.to_string())?;
    let temp = prepare_file(&destination, bytes)
        .map_err(|error| format!("Could not write file: {error}"))?;
    temp.persist_noclobber(&destination).map_err(|error| {
        if error.error.kind() == io::ErrorKind::AlreadyExists {
            format!(
                "Refusing to overwrite existing file '{}'; choose a new path.",
                destination.display()
            )
        } else {
            format!("Could not place output: {}", error.error)
        }
    })?;
    Ok(())
}

/// [`write_file_atomically`], but only while `path` still holds `expected`
/// (`None`: while nothing is there). The comparison is the last step before
/// the swap, so another program's change made since `expected` was read is
/// kept. `Ok(false)` means the file differs and nothing was written.
pub(crate) fn write_file_if_unchanged(
    path: &Path,
    expected: Option<&[u8]>,
    bytes: &[u8],
) -> Result<bool, String> {
    let destination = absolute_destination(path).map_err(|error| error.to_string())?;
    let temp = prepare_file(&destination, bytes)
        .map_err(|error| format!("Could not write file: {error}"))?
        .into_temp_path();
    let current = match std::fs::read(&destination) {
        Ok(current) => Some(current),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(format!("Could not check the current file: {error}")),
    };
    if current.as_deref() != expected {
        return Ok(false);
    }
    commit_sibling_temp_file(&temp, &destination)
        .map_err(|error| format!("Could not place output: {error}"))?;
    Ok(true)
}

fn absolute_destination(path: &Path) -> io::Result<std::path::PathBuf> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}

fn prepare_file(path: &Path, bytes: &[u8]) -> io::Result<tempfile::NamedTempFile> {
    let mut temp = create_sibling_temp(path, path)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    Ok(temp)
}

/// Unique, owned staging file. Keep the real extension because some format
/// libraries choose their encoder from it. `mode_from` is the existing file
/// whose permission bits the staging file takes: the destination a
/// replacement overwrites, or the source a new version copies.
pub(crate) fn create_sibling_temp(
    path: &Path,
    mode_from: &Path,
) -> io::Result<tempfile::NamedTempFile> {
    let path = absolute_destination(path)?;
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Output path has no parent"))?;
    std::fs::create_dir_all(parent)?;
    let suffix = format!(
        ".{}",
        path.extension()
            .and_then(|value| value.to_str())
            .unwrap_or("tmp")
    );
    let mut builder = tempfile::Builder::new();
    builder.prefix(".glasswork-").suffix(&suffix);
    // Published documents are ordinary user files (tempfile defaults to 0600);
    // the umask still applies. Private stores set their own mode.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o666));
    }
    let temp = builder.tempfile_in(parent)?;
    // fchmod ignores the umask, so 0600 stays 0600, and the commit renames
    // this file into place. The owner keeps write permission: publication
    // writers reopen the staging file by path, and a working version is
    // saved in place later, so a read-only (0444) source yields 0644.
    // A writer that renames its own file over the staging path (the XLSX
    // export) brings that file's mode instead. Best effort: some FUSE and
    // SMB mounts refuse chmod, and a save must not fail over a mode.
    #[cfg(unix)]
    if let Ok(existing) = std::fs::metadata(mode_from) {
        use std::os::unix::fs::PermissionsExt;
        let mode = (existing.permissions().mode() & 0o777) | 0o200;
        if let Err(error) = temp
            .as_file()
            .set_permissions(std::fs::Permissions::from_mode(mode))
        {
            tracing::warn!(
                target: "atomic_file",
                "could not give {} mode {mode:o}: {error}",
                path.display()
            );
        }
    }
    #[cfg(not(unix))]
    let _ = mode_from;
    Ok(temp)
}

fn ensure_sibling_paths(temp: &Path, destination: &Path) -> io::Result<()> {
    if temp.parent() != destination.parent() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "atomic document commits require a sibling temporary file",
        ));
    }
    Ok(())
}

#[cfg(windows)]
fn commit_sibling_temp_file_windows(temp: &Path, destination: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };

    /// Windows replace-rename fails when ANOTHER process holds the
    /// destination open — and in the folders users actually keep models
    /// in, something usually does for a moment: Dropbox/OneDrive hashing
    /// the file we wrote seconds earlier, antivirus, the search indexer.
    /// Those handles are transient, so a short bounded retry absorbs them
    /// (~1.5s worst case). Only the two lock error codes retry; anything
    /// else fails fast.
    const ERROR_ACCESS_DENIED: i32 = 5;
    const ERROR_SHARING_VIOLATION: i32 = 32;
    const MAX_ATTEMPTS: u32 = 10;

    let temp = windows_extended_path(temp)?;
    let destination = windows_extended_path(destination)?;
    let temp_wide: Vec<u16> = temp.as_os_str().encode_wide().chain(Some(0)).collect();
    let destination_wide: Vec<u16> = destination
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();

    let mut delay = std::time::Duration::from_millis(30);
    let mut last_error = io::Error::other("unreachable");
    for attempt in 0..MAX_ATTEMPTS {
        let moved = unsafe {
            MoveFileExW(
                temp_wide.as_ptr(),
                destination_wide.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if moved != 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        let code = error.raw_os_error().unwrap_or(0);
        if code != ERROR_ACCESS_DENIED && code != ERROR_SHARING_VIOLATION {
            return Err(error);
        }
        last_error = error;
        if attempt + 1 < MAX_ATTEMPTS {
            std::thread::sleep(delay);
            delay = (delay * 2).min(std::time::Duration::from_millis(250));
        }
    }
    Err(io::Error::new(
        last_error.kind(),
        format!(
            "Could not replace '{}' — another program is holding it open \
             (likely Dropbox/OneDrive sync, antivirus, or the file is open \
             in Excel). Close it or pause sync and export again. ({last_error})",
            destination.display()
        ),
    ))
}

#[cfg(windows)]
fn windows_extended_path(path: &Path) -> io::Result<std::path::PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::{Component, Prefix};

    // Verbatim paths disable Win32's slash and dot-component normalization.
    // Normalize BEFORE adding that prefix, without lossy Unicode conversion.
    let units: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .map(|unit| {
            if unit == b'/' as u16 {
                b'\\' as u16
            } else {
                unit
            }
        })
        .collect();
    let absolute = std::path::absolute(OsString::from_wide(&units))?;
    let Some(Component::Prefix(prefix)) = absolute.components().next() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Windows output has no absolute prefix",
        ));
    };
    let mut extended = match prefix.kind() {
        Prefix::Verbatim(_)
        | Prefix::VerbatimDisk(_)
        | Prefix::VerbatimUNC(_, _)
        | Prefix::DeviceNS(_) => return Ok(absolute),
        Prefix::UNC(_, _) => {
            let mut extended = OsString::from(r"\\?\UNC\");
            let units: Vec<u16> = absolute.as_os_str().encode_wide().skip(2).collect();
            extended.push(OsString::from_wide(&units));
            return Ok(extended.into());
        }
        Prefix::Disk(_) => OsString::from(r"\\?\"),
    };
    extended.push(absolute);
    Ok(extended.into())
}

#[cfg(test)]
mod tests {
    #[test]
    fn killed_document_publication_preserves_whole_original_or_replacement() {
        use crate::glass_docx::{DocxCreateSpec, DocxDocument, DocxNewParagraph};
        use sha2::{Digest, Sha256};
        for repeat in 1..=3 {
            for format in ["docx", "pdf"] {
                for phase in ["staged", "published"] {
                    let root = tempfile::Builder::new()
                        .prefix("glasswork-document-crash-")
                        .tempdir()
                        .unwrap()
                        .keep();
                    let old = root.join(format!("original.{format}"));
                    let new = root.join(format!("replacement.{format}"));
                    let destination = root.join(format!("document.{format}"));
                    for (path, text) in [
                        (&old, "Original approved content"),
                        (&new, "Replacement reviewed content"),
                    ] {
                        if format == "docx" {
                            let document = DocxDocument::create(&DocxCreateSpec {
                                paragraphs: vec![DocxNewParagraph {
                                    text: text.into(),
                                    style: None,
                                }],
                                ..Default::default()
                            })
                            .unwrap();
                            std::fs::write(path, document.source_bytes()).unwrap();
                        } else {
                            crate::document_extract::create_text_pdf(
                                path,
                                "Synthetic publication fixture",
                                text,
                            )
                            .unwrap();
                        }
                    }
                    std::fs::copy(&old, &destination).unwrap();
                    let case = serde_json::json!({"format":format,"phase":phase,"repeat":repeat});
                    std::fs::write(
                        root.join("case.json"),
                        serde_json::to_vec_pretty(&case).unwrap(),
                    )
                    .unwrap();
                    crate::test_process::kill_at_checkpoint(
                        "utils::atomic_file::tests::document_publication_child",
                        &root,
                    );
                    let wanted =
                        std::fs::read(if phase == "staged" { &old } else { &new }).unwrap();
                    let actual = std::fs::read(&destination).unwrap();
                    assert_eq!(actual, wanted);
                    let result = serde_json::json!({"case":case,"passed":true,"destination_sha256":format!("{:x}",Sha256::digest(&actual)),"original_sha256":format!("{:x}",Sha256::digest(std::fs::read(&old).unwrap())),"replacement_sha256":format!("{:x}",Sha256::digest(std::fs::read(&new).unwrap()))});
                    std::fs::write(
                        root.join("result.json"),
                        serde_json::to_vec_pretty(&result).unwrap(),
                    )
                    .unwrap();
                    println!("DOCUMENT_CRASH_EVIDENCE {}", root.display());
                }
            }
        }
    }

    #[test]
    #[ignore = "bounded subprocess helper for document publication crash test"]
    fn document_publication_child() {
        let root = std::path::PathBuf::from(std::env::var_os("GLASSWORK_CRASH_FIXTURE").unwrap());
        let case: serde_json::Value =
            serde_json::from_slice(&std::fs::read(root.join("case.json")).unwrap()).unwrap();
        let format = case["format"].as_str().unwrap();
        let destination = root.join(format!("document.{format}"));
        let replacement = std::fs::read(root.join(format!("replacement.{format}"))).unwrap();
        let temp = super::prepare_file(&destination, &replacement).unwrap();
        if case["phase"] == "published" {
            super::commit_sibling_temp_file(temp.path(), &destination).unwrap();
        }
        crate::test_process::checkpoint(&root);
    }

    use super::*;

    #[cfg(windows)]
    #[test]
    fn extended_paths_normalize_slashes_and_dots_without_requiring_existing_files() {
        assert_eq!(
            windows_extended_path(Path::new(r"C:\Example User\draft/../Completed/receipt.pdf"))
                .unwrap(),
            std::path::PathBuf::from(r"\\?\C:\Example User\Completed\receipt.pdf")
        );
        assert_eq!(
            windows_extended_path(Path::new(r"\\server\share\Completed/receipt.pdf")).unwrap(),
            std::path::PathBuf::from(r"\\?\UNC\server\share\Completed\receipt.pdf")
        );
    }

    #[cfg(windows)]
    #[test]
    fn atomic_write_accepts_mixed_separator_destinations_for_creation_and_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let destination = dir
            .path()
            .join("Completed Client PDFs/r\u{e9}sum\u{e9} \u{5de5}\u{4f5c}.pdf");
        write_file_atomically(&destination, b"first").unwrap();
        write_file_atomically(&destination, b"replacement").unwrap();
        assert_eq!(std::fs::read(&destination).unwrap(), b"replacement");
        assert_eq!(
            std::fs::read_dir(destination.parent().unwrap())
                .unwrap()
                .count(),
            1
        );
    }

    #[test]
    fn new_file_writer_never_overwrites_an_existing_destination() {
        let dir = tempfile::tempdir().unwrap();
        let destination = dir.path().join("source.csv");
        write_new_file_atomically(&destination, b"first").unwrap();
        let error = write_new_file_atomically(&destination, b"second").unwrap_err();
        assert!(error.contains("Refusing to overwrite"), "{error}");
        assert_eq!(std::fs::read(&destination).unwrap(), b"first");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_file_that_no_longer_holds_the_expected_bytes_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.md");
        assert!(write_file_if_unchanged(&path, None, b"first").unwrap());
        assert!(write_file_if_unchanged(&path, Some(b"first"), b"second").unwrap());
        // Another program changed it, created it, or removed it.
        assert!(!write_file_if_unchanged(&path, Some(b"first"), b"third").unwrap());
        assert!(!write_file_if_unchanged(&path, None, b"third").unwrap());
        assert_eq!(std::fs::read(&path).unwrap(), b"second");
        let removed = dir.path().join("removed.md");
        assert!(!write_file_if_unchanged(&removed, Some(b"first"), b"third").unwrap());
        assert!(!removed.exists());
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            1,
            "a refused write leaves no staging file"
        );
    }

    #[test]
    fn release_safety_atomic_writers_never_share_temporary_files() {
        let dir = tempfile::tempdir().unwrap();
        let destination = dir.path().join("report.docx");
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let writers: Vec<_> = (0..8)
            .map(|index| {
                let destination = destination.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    let bytes = vec![index as u8; 128 * 1024];
                    barrier.wait();
                    write_file_atomically(&destination, &bytes).unwrap();
                })
            })
            .collect();
        for writer in writers {
            writer.join().unwrap();
        }
        let bytes = std::fs::read(&destination).unwrap();
        assert_eq!(bytes.len(), 128 * 1024);
        assert!(
            bytes.iter().all(|value| *value == bytes[0]),
            "one complete writer wins"
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn published_files_take_the_mode_of_an_ordinary_write() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let published = dir.path().join("report.docx");
        let ordinary = dir.path().join("notes.txt");
        write_file_atomically(&published, b"x").unwrap();
        std::fs::write(&ordinary, b"x").unwrap();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&published), mode(&ordinary));
    }

    #[cfg(unix)]
    #[test]
    fn a_replaced_file_keeps_its_private_mode() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let private = dir.path().join("private.docx");
        std::fs::write(&private, b"old").unwrap();
        std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o600)).unwrap();
        write_file_atomically(&private, b"new").unwrap();
        assert_eq!(std::fs::read(&private).unwrap(), b"new");
        let mode = std::fs::metadata(&private).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "{mode:o}");
    }

    #[test]
    fn commits_new_and_replacement_files_with_unicode_paths() {
        let dir = tempfile::tempdir().expect("temp dir");
        let destination = dir.path().join("résumé 工作簿.xlsx");
        let first_temp = dir.path().join("résumé 工作簿.xlsx.first.tmp");
        std::fs::write(&first_temp, b"first").expect("write first temp");

        commit_sibling_temp_file(&first_temp, &destination).expect("commit first document");
        assert_eq!(std::fs::read(&destination).expect("read first"), b"first");
        assert!(!first_temp.exists());

        let replacement_temp = dir.path().join("résumé 工作簿.xlsx.replacement.tmp");
        std::fs::write(&replacement_temp, b"replacement").expect("write replacement temp");
        commit_sibling_temp_file(&replacement_temp, &destination)
            .expect("replace existing document");
        assert_eq!(
            std::fs::read(&destination).expect("read replacement"),
            b"replacement"
        );
        assert!(!replacement_temp.exists());
    }

    #[test]
    fn refuses_non_sibling_commit_paths() {
        let dir = tempfile::tempdir().expect("temp dir");
        let other = tempfile::tempdir().expect("other temp dir");
        let temp = dir.path().join("model.xlsx.tmp");
        let destination = other.path().join("model.xlsx");
        std::fs::write(&temp, b"complete").expect("write temp");

        let error =
            commit_sibling_temp_file(&temp, &destination).expect_err("cross-dir commit refused");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(temp.exists());
        assert!(!destination.exists());
    }

    #[cfg(windows)]
    #[test]
    fn commits_a_file_beyond_the_legacy_windows_max_path() {
        let dir = tempfile::tempdir().expect("temp dir");
        let mut nested = dir.path().to_path_buf();
        for index in 0..16 {
            nested.push(format!("long-segment-{index:02}-abcdefgh"));
        }
        std::fs::create_dir_all(&nested).expect("create long directory");
        let destination = nested.join("résumé workbook.xlsx");
        let temp = nested.join("résumé workbook.xlsx.export.tmp");
        assert!(
            destination.to_string_lossy().encode_utf16().count() > 260,
            "fixture must cross MAX_PATH"
        );
        std::fs::write(&destination, b"old").expect("write destination");
        std::fs::write(&temp, b"new").expect("write temp");

        commit_sibling_temp_file(&temp, &destination).expect("replace long-path document");
        assert_eq!(std::fs::read(destination).expect("read output"), b"new");
    }
}
