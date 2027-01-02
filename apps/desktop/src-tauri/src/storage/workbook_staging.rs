//! Build XLSX ZIPs in the locked profile. Only the completed workbook goes
//! through the ordinary sibling-file publisher. After a process kill we can
//! recover scratch space without enumerating or deleting anything in a
//! user's document folder.
use super::artifact_versions::{publish_artifact_with_validation, ArtifactPublication};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const ROOT: &str = "workbook-staging";
const PREFIX: &str = "render-";
const WORKBOOK: &str = "draft.xlsx";

fn scratch(profile: Option<&Path>) -> io::Result<tempfile::TempDir> {
    let Some(profile) = profile else {
        // In-memory harnesses have no persistent profile.
        return tempfile::tempdir();
    };
    let root = profile.join(ROOT);
    fs::create_dir_all(&root)?;
    if !root.symlink_metadata()?.is_dir() {
        return Err(io::Error::other("Invalid workbook staging directory"));
    }
    let mut builder = tempfile::Builder::new();
    builder.prefix(PREFIX).rand_bytes(16);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    builder.tempdir_in(root)
}

pub(crate) fn publish<T>(
    profile: Option<&Path>,
    destination: &Path,
    mode: ArtifactPublication,
    render: impl FnOnce(&Path) -> Result<T, String>,
    validate: impl FnMut(&Path) -> Result<(), String>,
) -> Result<(PathBuf, T), String> {
    let dir = scratch(profile).map_err(|e| format!("Could not stage workbook: {e}"))?;
    let draft = dir.path().join(WORKBOOK);
    let receipt = render(&draft)?;
    publish_artifact_with_validation(
        destination,
        mode,
        None,
        |staging| {
            // Keep the destination's permissions and support external volumes.
            let mut input = fs::File::open(&draft).map_err(|e| e.to_string())?;
            let mut output = fs::OpenOptions::new()
                .write(true)
                .open(staging)
                .map_err(|e| e.to_string())?;
            io::copy(&mut input, &mut output)
                .map_err(|e| format!("Could not stage workbook: {e}"))?;
            Ok(receipt)
        },
        validate,
    )
}

/// Called once after taking the exclusive app-data lock, before any export.
/// Never follow links or remove an unknown file, even inside our own root.
pub(super) fn recover(profile: &Path) -> io::Result<()> {
    let root = profile.join(ROOT);
    match root.symlink_metadata() {
        Ok(meta) if meta.is_dir() => {}
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => return Ok(()),
    }
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir()
            || !entry
                .file_name()
                .to_str()
                .and_then(|name| name.strip_prefix(PREFIX))
                .is_some_and(|id| id.len() == 16 && id.bytes().all(|c| c.is_ascii_alphanumeric()))
        {
            continue;
        }
        let dir = entry.path();
        for name in [
            WORKBOOK,
            "draft.xlsx.export.tmp",
            "draft.xlsx.export.tmp.surgery.tmp",
            "draft.xlsx.export.tmp.tmp",
        ] {
            let path = dir.join(name);
            if path.symlink_metadata().is_ok_and(|m| m.is_file()) {
                fs::remove_file(path)?;
            }
        }
        if fs::read_dir(&dir)?.next().is_none() {
            fs::remove_dir(dir)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_zip_recovers_only_private_scratch() {
        const CHILD: &str = "GLASSWORK_TEST_INTERRUPTED_ZIP";
        if let Some(root) = std::env::var_os(CHILD) {
            let root = PathBuf::from(root);
            let _: Result<_, String> = publish(
                Some(&root),
                &root.join("Documents/book.xlsx"),
                ArtifactPublication::Replace,
                |draft| -> Result<(), String> {
                    let temp = draft.with_extension("xlsx.export.tmp.surgery.tmp");
                    fs::write(temp, b"partial zip").unwrap();
                    fs::write(root.join("ready"), b"").unwrap();
                    std::thread::sleep(std::time::Duration::from_secs(30));
                    Err("child was not killed".into())
                },
                |_| Ok(()),
            );
            panic!("child unexpectedly returned");
        }
        let root = tempfile::tempdir().unwrap();
        let docs = root.path().join("Documents");
        fs::create_dir(&docs).unwrap();
        let original = docs.join("book.xlsx");
        let other = docs.join(".glasswork-other.xlsx.export.tmp.surgery.tmp");
        fs::write(&original, b"original").unwrap();
        fs::write(&other, b"unrelated").unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "storage::workbook_staging::tests::interrupted_zip_recovers_only_private_scratch",
            ])
            .env(CHILD, root.path())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !root.path().join("ready").exists() && std::time::Instant::now() < deadline {
            if child.try_wait().unwrap().is_some() {
                panic!("child exited before staging")
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(root.path().join("ready").exists());
        let scratch = root.path().join(ROOT);
        assert_eq!(fs::read_dir(&scratch).unwrap().count(), 1);
        assert_eq!(fs::read_dir(&docs).unwrap().count(), 2);
        #[cfg(unix)]
        std::os::unix::fs::symlink(&docs, scratch.join("render-1234567890abcdef")).unwrap();
        fs::write(docs.join(WORKBOOK), b"unrelated draft").unwrap();
        recover(root.path()).unwrap();
        assert!(fs::read_dir(&scratch).unwrap().all(|e| e
            .unwrap()
            .file_type()
            .unwrap()
            .is_symlink()));
        assert_eq!(fs::read(original).unwrap(), b"original");
        assert_eq!(fs::read(other).unwrap(), b"unrelated");
        assert_eq!(fs::read(docs.join(WORKBOOK)).unwrap(), b"unrelated draft");
    }
}
