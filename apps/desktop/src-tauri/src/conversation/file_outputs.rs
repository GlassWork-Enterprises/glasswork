//! Stable snapshots of run-authored prose; no filesystem reads or writes.
use super::store::CreateThreadOutputInput;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::Path;
pub(crate) const MAX_FILES: usize = 5;
pub(crate) const MAX_BYTES: usize = 256 * 1024;
pub(crate) fn is_document(path: &Path) -> bool {
    path.extension().and_then(|v| v.to_str()).is_some_and(|v| {
        matches!(
            v.to_ascii_lowercase().as_str(),
            "md" | "markdown" | "txt" | "rst"
        )
    })
}
/// The caller supplies already-authorized UTF-8 bytes. Stable run/path identity
/// lets progress and terminal snapshots update one artifact without duplicates.
pub(crate) fn snapshot(
    thread: &str,
    run: &str,
    path: &Path,
    body: &str,
    partial: bool,
    incomplete: Option<&Value>,
) -> CreateThreadOutputInput {
    let path = path.to_string_lossy().to_string();
    let mut hash = Sha256::new();
    hash.update(b"glasswork-run-file-output-v1\0");
    hash.update((run.len() as u64).to_be_bytes());
    hash.update(run.as_bytes());
    hash.update(path.as_bytes());
    let mut end = body.len().min(MAX_BYTES);
    while !body.is_char_boundary(end) {
        end -= 1;
    }
    let text = &body[..end];
    let mut metadata = json!({"path":path,"source":"run_files","bodySha256":format!("{:x}",Sha256::digest(text.as_bytes()))});
    if end < body.len() {
        metadata["truncated"] = json!(true);
    }
    if let Some(value) = incomplete {
        metadata["runCompletion"] = value.clone();
    }
    CreateThreadOutputInput {
        id: Some(format!("out_file_{:x}", hash.finalize())),
        thread_id: thread.into(),
        run_id: Some(run.into()),
        kind: "document".into(),
        title: Path::new(&path)
            .file_name()
            .map(|v| v.to_string_lossy().to_string())
            .unwrap_or_else(|| path.clone()),
        status: Some(if partial { "partial" } else { "ready" }.into()),
        path: Some(path),
        content: json!({"body":text,"metadata":metadata}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshots_are_run_scoped_bounded_utf8_and_explicitly_partial() {
        let text = format!("a{}", "😀".repeat(MAX_BYTES / 4 + 1));
        let path = Path::new("/synthetic/report.md");
        let first = snapshot("thread", "run", path, &text, true, None);
        let next = snapshot("thread", "run", path, "final", false, None);
        let other = snapshot("thread", "other-run", path, "final", false, None);
        assert_eq!(first.id, next.id);
        assert_ne!(first.id, other.id);
        assert_eq!(first.status.as_deref(), Some("partial"));
        assert_eq!(next.status.as_deref(), Some("ready"));
        let body = first.content["body"].as_str().unwrap();
        assert!(body.len() <= MAX_BYTES);
        assert!(text.starts_with(body));
        assert_eq!(first.content["metadata"]["truncated"], true);
        assert!(next.content["metadata"].get("truncated").is_none());
        assert!(next.content["metadata"].get("runCompletion").is_none());
    }
}
