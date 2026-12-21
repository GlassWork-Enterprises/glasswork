//! Content-addressed store for message attachments the ledger cannot hold.
//!
//! The conversation ledger keeps `{kind, label, mime}` per attachment and
//! deliberately keeps image bytes out of SQLite. Until now a pasted image
//! therefore existed only in the composer's memory: the transcript could
//! show a filename but never the image, and editing a sent message after a
//! restart had nothing to give back. This store makes the bytes durable and
//! addressable, so a message can carry a reference that survives the process.
//!
//! Layout: one file per distinct payload at `<root>/<sha256>.<ext>`. The
//! file name IS the attachment id — content-addressed, so the same image
//! pasted twice costs one file, and self-describing, so a reader recovers
//! the media type from the extension without a database row. Only image
//! types are accepted today; the extension allowlist doubles as the
//! validation a reader applies before touching the filesystem, which is
//! why `read` never accepts a path from the caller.
//!
//! Garbage collection is not wired yet. The design leaves it a plain diff:
//! the stored set is this directory's listing, the reference set is every
//! `attachmentId` in `thread_messages.metadata_json`, and a sweep deletes
//! the difference. Nothing here needs a schema change to support that.

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use super::db;

/// Mirrors `MAX_IMAGE_BYTES` in the agent loop: an image the model would
/// refuse anyway is not worth keeping.
pub const MAX_ATTACHMENT_BYTES: usize = 5 * 1024 * 1024;

/// (mime, extension) pairs this store accepts. Extension is the only thing
/// `document_read` and the loop's image detection look at, so a stored
/// file must carry a real one.
const IMAGE_TYPES: &[(&str, &str)] = &[
    ("image/png", "png"),
    ("image/jpeg", "jpg"),
    ("image/gif", "gif"),
    ("image/webp", "webp"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredAttachment {
    /// `<sha256>.<ext>` — stable across restarts and machines.
    pub id: String,
    pub path: PathBuf,
    pub mime: String,
    pub size_bytes: u64,
}

pub fn store_root() -> Option<PathBuf> {
    db::app_data_dir().map(|dir| dir.join("attachment_blobs"))
}

pub fn put(bytes: &[u8], mime: &str) -> Result<StoredAttachment, String> {
    let root = store_root().ok_or("attachment store is not initialized")?;
    put_with(&root, bytes, mime)
}

pub fn read(id: &str) -> Result<(Vec<u8>, String), String> {
    let root = store_root().ok_or("attachment store is not initialized")?;
    read_with(&root, id)
}

pub fn put_with(root: &Path, bytes: &[u8], mime: &str) -> Result<StoredAttachment, String> {
    if bytes.is_empty() {
        return Err("attachment is empty".to_string());
    }
    if bytes.len() > MAX_ATTACHMENT_BYTES {
        return Err(format!(
            "attachment is {} bytes; the limit is {} bytes",
            bytes.len(),
            MAX_ATTACHMENT_BYTES
        ));
    }
    let (mime, ext) = canonical_type(mime)
        .ok_or_else(|| format!("unsupported attachment type {mime:?}; images only"))?;
    std::fs::create_dir_all(root)
        .map_err(|error| format!("could not create {}: {error}", root.display()))?;

    let digest = Sha256::digest(bytes);
    let id = format!("{:x}.{ext}", digest);
    let path = root.join(&id);

    // create_new is the atomic claim (the gr_files convention): two sends of
    // the same image race here and exactly one writes. The loser sees
    // AlreadyExists and trusts the winner — same hash, same bytes — after a
    // cheap size check that would only fail on a torn earlier write.
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
    {
        Ok(mut file) => {
            use std::io::Write as _;
            if let Err(error) = file.write_all(bytes) {
                let _ = std::fs::remove_file(&path);
                return Err(format!("could not write {}: {error}", path.display()));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            let existing = std::fs::metadata(&path)
                .map_err(|error| format!("could not stat {}: {error}", path.display()))?;
            if existing.len() != bytes.len() as u64 {
                // A torn write from an earlier crash. Replace it: the hash
                // in the name is the authority on what the bytes must be.
                std::fs::write(&path, bytes)
                    .map_err(|error| format!("could not repair {}: {error}", path.display()))?;
            }
        }
        Err(error) => return Err(format!("could not create {}: {error}", path.display())),
    }

    Ok(StoredAttachment {
        id,
        path,
        mime: mime.to_string(),
        size_bytes: bytes.len() as u64,
    })
}

pub fn read_with(root: &Path, id: &str) -> Result<(Vec<u8>, String), String> {
    let (_, ext) = parse_id(id)?;
    let mime = IMAGE_TYPES
        .iter()
        .find(|(_, candidate)| *candidate == ext)
        .map(|(mime, _)| mime.to_string())
        .ok_or_else(|| format!("unsupported attachment id {id:?}"))?;
    let path = root.join(id);
    let bytes = std::fs::read(&path)
        .map_err(|error| format!("attachment {id} is not in the store: {error}"))?;
    Ok((bytes, mime))
}

/// Path a stored id resolves to, without reading it. Validates the id the
/// same way `read` does so a caller cannot smuggle a path through it.
pub fn path_for(root: &Path, id: &str) -> Result<PathBuf, String> {
    parse_id(id)?;
    Ok(root.join(id))
}

fn canonical_type(mime: &str) -> Option<(&'static str, &'static str)> {
    let mime = mime.trim().to_ascii_lowercase();
    let mime = mime.split(';').next().unwrap_or("").trim();
    // `image/jpg` is common in the wild and means jpeg.
    let mime = if mime == "image/jpg" {
        "image/jpeg"
    } else {
        mime
    };
    IMAGE_TYPES
        .iter()
        .copied()
        .find(|(known, _)| *known == mime)
}

/// Split `<sha256>.<ext>` and reject anything that is not exactly that:
/// 64 lowercase hex characters, a dot, an allowlisted extension. This is the
/// whole filesystem boundary for reads, so it is strict on purpose.
fn parse_id(id: &str) -> Result<(&str, &str), String> {
    let (hash, ext) = id
        .split_once('.')
        .ok_or_else(|| format!("malformed attachment id {id:?}"))?;
    let hex_ok = hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    let ext_ok = IMAGE_TYPES.iter().any(|(_, known)| *known == ext);
    if !hex_ok || !ext_ok {
        return Err(format!("malformed attachment id {id:?}"));
    }
    Ok((hash, ext))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3];

    #[test]
    fn put_is_content_addressed_and_idempotent() {
        let dir = tempdir().unwrap();
        let first = put_with(dir.path(), PNG, "image/png").unwrap();
        let second = put_with(dir.path(), PNG, "image/png").unwrap();
        assert_eq!(first, second, "same bytes must resolve to the same id");
        assert!(first.id.ends_with(".png"));
        assert_eq!(first.id.len(), 64 + 4);
        assert_eq!(first.size_bytes, PNG.len() as u64);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);

        let (bytes, mime) = read_with(dir.path(), &first.id).unwrap();
        assert_eq!(bytes, PNG);
        assert_eq!(mime, "image/png");
    }

    #[test]
    fn different_bytes_get_different_files() {
        let dir = tempdir().unwrap();
        let a = put_with(dir.path(), PNG, "image/png").unwrap();
        let b = put_with(dir.path(), &[PNG, &[9u8]].concat(), "image/png").unwrap();
        assert_ne!(a.id, b.id);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn mime_is_normalised_and_non_images_are_refused() {
        let dir = tempdir().unwrap();
        let jpg = put_with(dir.path(), PNG, "IMAGE/JPG; charset=binary").unwrap();
        assert!(jpg.id.ends_with(".jpg"));
        assert_eq!(jpg.mime, "image/jpeg");

        let error = put_with(dir.path(), PNG, "application/pdf").unwrap_err();
        assert!(error.contains("images only"), "{error}");
        let error = put_with(dir.path(), &[], "image/png").unwrap_err();
        assert!(error.contains("empty"), "{error}");
    }

    #[test]
    fn oversize_payloads_are_refused_before_touching_disk() {
        let dir = tempdir().unwrap();
        let big = vec![0u8; MAX_ATTACHMENT_BYTES + 1];
        let error = put_with(dir.path(), &big, "image/png").unwrap_err();
        assert!(error.contains("limit"), "{error}");
        assert!(!dir.path().exists() || std::fs::read_dir(dir.path()).unwrap().count() == 0);
    }

    #[test]
    fn a_torn_earlier_write_is_repaired_on_the_next_put() {
        let dir = tempdir().unwrap();
        let expected = put_with(dir.path(), PNG, "image/png").unwrap();
        std::fs::write(&expected.path, &PNG[..3]).unwrap();
        let repaired = put_with(dir.path(), PNG, "image/png").unwrap();
        assert_eq!(repaired.id, expected.id);
        assert_eq!(std::fs::read(&expected.path).unwrap(), PNG);
    }

    #[test]
    fn read_rejects_anything_that_is_not_a_store_id() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("secret.txt"), b"nope").unwrap();
        for bad in [
            "secret.txt",
            "../secret.txt",
            "/etc/passwd",
            "0123456789abcdef.png",
            &format!("{}.exe", "a".repeat(64)),
            &format!("{}.PNG", "a".repeat(64)),
            &format!("{}/x.png", "a".repeat(64)),
        ] {
            let error = read_with(dir.path(), bad).unwrap_err();
            assert!(
                error.contains("malformed") || error.contains("unsupported"),
                "{bad}: {error}"
            );
        }
        let missing = format!("{}.png", "b".repeat(64));
        let error = read_with(dir.path(), &missing).unwrap_err();
        assert!(error.contains("not in the store"), "{error}");
    }

    #[test]
    fn path_for_validates_like_read() {
        let dir = tempdir().unwrap();
        let ok = format!("{}.webp", "c".repeat(64));
        assert_eq!(path_for(dir.path(), &ok).unwrap(), dir.path().join(&ok));
        assert!(path_for(dir.path(), "../x.png").is_err());
    }
}
