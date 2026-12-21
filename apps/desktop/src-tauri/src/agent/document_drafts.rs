//! Durable private DOCX and PPTX working copies. No publication, source replacement,
//! transaction replay, or model-supplied ownership/path authority.
use crate::conversation::store::{self, CreateThreadOutputInput};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq)]
enum DraftFormat {
    Docx,
    Pptx,
}

impl DraftFormat {
    fn key(self) -> &'static str {
        match self {
            Self::Docx => "docx",
            Self::Pptx => "pptx",
        }
    }
    fn kind(self) -> String {
        format!("{}_draft", self.key())
    }
    fn marker(self) -> String {
        format!("agent_{}_draft", self.key())
    }
    fn prefix(self) -> String {
        format!("out_{}_draft_", self.key())
    }
    fn of(output: &store::ThreadOutput) -> Option<Self> {
        [Self::Docx, Self::Pptx]
            .into_iter()
            .find(|f| output.kind == f.kind() && output.content["source"] == f.marker())
    }
    fn max_bytes(self) -> usize {
        match self {
            Self::Docx => crate::glass_docx::MAX_SOURCE_BYTES,
            Self::Pptx => crate::glass_slides::MAX_SOURCE_BYTES,
        }
    }
    fn inspect(self, bytes: &[u8]) -> Result<(serde_json::Value, &'static str), String> {
        match self {
            Self::Docx => {
                let doc = crate::glass_docx::DocxDocument::open(bytes.to_vec())?;
                let ext = match doc.descriptor().format {
                    crate::glass_docx::DocxFormat::Docx => "docx",
                    crate::glass_docx::DocxFormat::Docm => "docm",
                };
                Ok((
                    serde_json::to_value(doc.revision()).map_err(|e| e.to_string())?,
                    ext,
                ))
            }
            Self::Pptx => {
                let doc = crate::glass_slides::SlidesDocument::open(bytes.to_vec())?;
                let ext = doc
                    .format()
                    .ok_or("Deck has no declared format")?
                    .extension();
                Ok((
                    serde_json::to_value(doc.revision()).map_err(|e| e.to_string())?,
                    ext,
                ))
            }
        }
    }
}

#[cfg(test)]
fn identity(run: &str, handle: &str) -> String {
    identity_for(DraftFormat::Docx, run, handle)
}
fn identity_for(format: DraftFormat, run: &str, handle: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(format!("glasswork-{}-draft-v1\0", format.key()));
    hash.update((run.len() as u64).to_be_bytes());
    hash.update(run.as_bytes());
    hash.update(handle.as_bytes());
    format!("{:x}", hash.finalize())
}

/// Persist immutable bytes first, then atomically replace the discoverable
/// handle in the conversation ledger. A crash between them cannot invalidate
/// the previous acknowledged copy. Unacknowledged orphan bytes are never replayed.
pub(crate) fn retain(
    root: &Path,
    thread: &str,
    run: &str,
    handle: &str,
    source: Option<&str>,
    bytes: &[u8],
) -> Result<PathBuf, String> {
    retain_as(DraftFormat::Docx, root, thread, run, handle, source, bytes)
}

pub(crate) fn retain_pptx(
    root: &Path,
    thread: &str,
    run: &str,
    handle: &str,
    source: Option<&str>,
    bytes: &[u8],
) -> Result<PathBuf, String> {
    retain_as(DraftFormat::Pptx, root, thread, run, handle, source, bytes)
}

fn retain_as(
    format: DraftFormat,
    root: &Path,
    thread: &str,
    run: &str,
    handle: &str,
    source: Option<&str>,
    bytes: &[u8],
) -> Result<PathBuf, String> {
    let (revision, extension) = format.inspect(bytes)?;
    let id = identity_for(format, run, handle);
    let directory = root.join("agent-drafts").join(format.key()).join(&id);
    let hash = format!("{:x}", Sha256::digest(bytes));
    let path = directory.join(format!("recovery-{}.{}", &hash[..16], extension));
    retain_bytes(root, &directory, &path, bytes)?;
    #[cfg(test)]
    if std::env::var("GLASSWORK_DOCUMENT_DRAFT_CRASH_PHASE").as_deref() == Ok("before_ledger")
        && std::env::var_os("GLASSWORK_CRASH_FIXTURE")
            .map(PathBuf::from)
            .as_deref()
            == Some(root)
    {
        crate::test_process::checkpoint(root);
    }

    let title = source
        .and_then(|p| Path::new(p).file_name())
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| format!("New document.{extension}"));
    crate::storage::db::with_db(|connection| {
        let output_id = format!("{}{id}", format.prefix());
        let previous = store::get_thread_output_conn(connection, &output_id)?;
        let mut content = serde_json::json!({"source":format.marker(),"sourcePath":source,"revision":revision,"sha256":hash});
        if let Some(attempt) = previous.as_ref().and_then(|p|p.content.get("copyAttempt")) {
            content["copyAttempt"] = attempt.clone();
        }
        store::create_thread_output_conn(connection, CreateThreadOutputInput {
        id: Some(output_id), thread_id: thread.into(), run_id: Some(run.into()),
        kind: format.kind(), title: format!("Recovery draft — {title}"), status: Some("unexported".into()),
        path: Some(path.to_string_lossy().into_owned()),
        content,
        })
    }).map_err(|e| e.to_string())?;
    // The new handle is committed, so nothing can reach the copies it
    // replaced. Before the commit they stay: a crash must leave the last
    // acknowledged copy readable.
    remove_superseded(&directory, &path);
    Ok(path)
}

/// A file this module wrote: `recovery-<16 hex>.<extension>`. A copy the
/// user opened and edited forks beside it as `recovery-<16 hex>_v02.<ext>`,
/// which is theirs.
fn is_retained_copy(name: &str) -> bool {
    name.strip_prefix("recovery-")
        .and_then(|rest| rest.split_once('.'))
        .is_some_and(|(hash, _)| hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Delete every retained copy in a handle's folder except `keep`.
fn remove_superseded(directory: &Path, keep: &Path) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let recovery = is_retained_copy(&entry.file_name().to_string_lossy());
        if recovery && path != keep && entry.file_type().is_ok_and(|kind| kind.is_file()) {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// The ledger remains the owner until every private directory is gone. A
/// retry after a crash may encounter directories a previous attempt removed.
pub(crate) fn remove_thread_copies(
    root: Option<&Path>,
    outputs: &[store::ThreadOutput],
) -> Result<(), String> {
    for output in outputs {
        let Some(format) = DraftFormat::of(output) else {
            continue;
        };
        let Some(id) = output.id.strip_prefix(&format.prefix()) else {
            continue;
        };
        if id.len() != 64 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            continue;
        }
        let mut path = root
            .ok_or("Private draft storage is unavailable")?
            .to_owned();
        for part in ["agent-drafts", format.key(), id] {
            path.push(part);
            match std::fs::symlink_metadata(&path) {
                Ok(metadata) if metadata.is_dir() => {}
                Ok(_) => {
                    return Err(format!(
                        "Invalid private draft directory {}",
                        path.display()
                    ))
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
                Err(e) => return Err(format!("Could not inspect private draft directory: {e}")),
            }
            if part == id {
                std::fs::remove_dir_all(&path)
                    .map_err(|e| format!("Could not remove private draft directory: {e}"))?;
            }
        }
    }
    Ok(())
}

fn retain_bytes(root: &Path, directory: &Path, path: &Path, bytes: &[u8]) -> Result<(), String> {
    let relative = directory.strip_prefix(root).map_err(|e| e.to_string())?;
    let mut current = root.to_path_buf();
    for part in relative.components() {
        if !matches!(part, std::path::Component::Normal(_)) {
            return Err("Invalid private draft directory".into());
        }
        current.push(part);
        match std::fs::create_dir(&current) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.to_string()),
        }
        let metadata = std::fs::symlink_metadata(&current).map_err(|e| e.to_string())?;
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Err("Private draft storage is not a directory".into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&current, std::fs::Permissions::from_mode(0o700))
                .map_err(|e| e.to_string())?;
        }
    }
    if path.symlink_metadata().is_ok() {
        let metadata = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
        if metadata.file_type().is_symlink()
            || !metadata.is_file()
            || std::fs::read(path).map_err(|e| e.to_string())? != bytes
        {
            return Err("The retained draft path has conflicting contents".into());
        }
        return Ok(());
    }
    let mut staging = tempfile::NamedTempFile::new_in(directory).map_err(|e| e.to_string())?;
    staging.write_all(bytes).map_err(|e| e.to_string())?;
    staging.as_file().sync_all().map_err(|e| e.to_string())?;
    staging.persist_noclobber(path).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    std::fs::File::open(directory)
        .and_then(|f| f.sync_all())
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// A canonical save published this exact revision. Never let an older save
/// hide a newer private working copy; keep the bytes and user copy receipts.
pub(crate) fn mark_published(run: &str, handle: &str, hash: &str) -> Result<(), String> {
    mark_published_as(DraftFormat::Docx, run, handle, hash)
}
pub(crate) fn mark_pptx_published(run: &str, handle: &str, hash: &str) -> Result<(), String> {
    mark_published_as(DraftFormat::Pptx, run, handle, hash)
}
fn mark_published_as(
    format: DraftFormat,
    run: &str,
    handle: &str,
    hash: &str,
) -> Result<(), String> {
    let id = format!("{}{}", format.prefix(), identity_for(format, run, handle));
    crate::storage::db::with_db(|conn| {
        let Some(current) = store::get_thread_output_conn(conn, &id)? else {
            return Ok(());
        };
        if DraftFormat::of(&current) != Some(format) || current.run_id.as_deref() != Some(run) {
            return Err("Recovery publication ownership mismatch".into());
        }
        if current.content["sha256"].as_str() != Some(hash) || current.status == "published" {
            return Ok(());
        }
        store::create_thread_output_conn(
            conn,
            CreateThreadOutputInput {
                id: Some(current.id),
                thread_id: current.thread_id,
                run_id: current.run_id,
                kind: current.kind,
                title: current.title,
                status: Some("published".into()),
                path: current.path,
                content: current.content,
            },
        )?;
        Ok(())
    })
    .map_err(|e| e.to_string())
}

struct DraftSnapshot {
    output: store::ThreadOutput,
    bytes: Vec<u8>,
    extension: String,
}

fn load_snapshot(
    root: &Path,
    thread: &str,
    id: &str,
    expected_hash: &str,
) -> Result<DraftSnapshot, String> {
    let output = store::list_thread_outputs(thread)
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|o| o.id == id && DraftFormat::of(o).is_some())
        .ok_or("The recovery draft is not owned by this conversation")?;
    if output.content["sha256"].as_str() != Some(expected_hash) {
        return Err("The recovery draft changed. Review its newer copy before saving.".into());
    }
    let format = DraftFormat::of(&output).ok_or("Invalid recovery format")?;
    let folder = id
        .strip_prefix(&format.prefix())
        .filter(|v| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or("Invalid recovery identity")?;
    let directory = root.join("agent-drafts").join(format.key()).join(folder);
    let path = PathBuf::from(output.path.as_deref().ok_or("Recovery path unavailable")?);
    let ext = path
        .extension()
        .and_then(|v| v.to_str())
        .filter(|v| match format {
            DraftFormat::Docx => matches!(*v, "docx" | "docm"),
            DraftFormat::Pptx => matches!(*v, "pptx" | "pptm" | "potx"),
        })
        .ok_or("Invalid recovery format")?
        .to_owned();
    if expected_hash.len() != 64
        || !expected_hash.bytes().all(|b| b.is_ascii_hexdigit())
        || path != directory.join(format!("recovery-{}.{}", &expected_hash[..16], ext))
    {
        return Err("Recovery path does not match its retained identity".into());
    }
    // Verify each private ancestor, not only the leaf, before opening bytes.
    for p in [
        root.join("agent-drafts"),
        root.join("agent-drafts").join(format.key()),
        directory,
        path.clone(),
    ] {
        if std::fs::symlink_metadata(p)
            .map_err(|e| e.to_string())?
            .file_type()
            .is_symlink()
        {
            return Err("Recovery path is a symbolic link".into());
        }
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&path)
        .map_err(|e| e.to_string())?
        .take(format.max_bytes() as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > format.max_bytes() || format!("{:x}", Sha256::digest(&bytes)) != expected_hash
    {
        return Err("The retained recovery bytes changed; no copy was saved".into());
    }
    let (revision, _) = format.inspect(&bytes)?;
    if revision != output.content["revision"] {
        return Err("Recovery revision does not match its receipt".into());
    }
    Ok(DraftSnapshot {
        output,
        bytes,
        extension: ext,
    })
}

pub(crate) fn copy_dialog_defaults(
    root: &Path,
    thread: &str,
    id: &str,
    expected: &str,
) -> Result<(String, Option<PathBuf>, String), String> {
    let snapshot = load_snapshot(root, thread, id, expected)?;
    let source = snapshot.output.content["sourcePath"]
        .as_str()
        .map(PathBuf::from);
    let name = source
        .as_ref()
        .and_then(|p| p.file_stem())
        .map(|s| format!("{}-recovered.{}", s.to_string_lossy(), snapshot.extension))
        .unwrap_or_else(|| format!("Recovered document.{}", snapshot.extension));
    let project_dir = store::get_thread(thread)
        .map_err(|e| e.to_string())?
        .and_then(|t| t.project_id)
        .map(|id| crate::storage::projects::get_project(&id))
        .transpose()
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|p| PathBuf::from(p.working_directory));
    let directory = source
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .filter(|p| p.is_dir())
        .or(project_dir.filter(|p| p.is_dir()));
    Ok((name, directory, snapshot.extension))
}

/// Update only the copy receipt under the same database lock as ownership and
/// revision checks. A newer agent draft or another save cannot be overwritten
/// by a late completion from this attempt.
fn copy_receipt(
    thread: &str,
    id: &str,
    expected: &str,
    attempt: &serde_json::Value,
    begin: bool,
) -> Result<(), String> {
    crate::storage::db::with_db(|conn| {
        let current =
            store::get_thread_output_conn(conn, id)?.ok_or("Recovery draft unavailable")?;
        if current.thread_id != thread || DraftFormat::of(&current).is_none() {
            return Err("Recovery ownership mismatch".into());
        }
        if begin && current.content["sha256"].as_str() != Some(expected) {
            return Err("The recovery draft changed. Review its newer copy before saving.".into());
        }
        if !begin && current.content["copyAttempt"]["id"] != attempt["id"] {
            return Err("A newer copy attempt owns the recovery receipt".into());
        }
        let mut content = current.content;
        content["copyAttempt"] = attempt.clone();
        store::create_thread_output_as_conn(
            conn,
            CreateThreadOutputInput {
                id: Some(current.id),
                thread_id: current.thread_id,
                run_id: current.run_id,
                kind: current.kind,
                title: current.title,
                status: Some(current.status),
                path: current.path,
                content,
            },
            crate::conversation::ledger::LedgerActor::User,
        )?;
        Ok(())
    })
    .map_err(|e| e.to_string())
}

pub(crate) fn save_copy(
    root: &Path,
    thread: &str,
    id: &str,
    expected: &str,
    destination: &Path,
) -> Result<(String, Option<String>), String> {
    use crate::storage::artifact_versions::{
        publish_artifact_with_validation, refuse_source_overwrite, ArtifactPublication,
    };
    let snapshot = load_snapshot(root, thread, id, expected)?;
    if !destination.is_absolute()
        || destination
            .extension()
            .and_then(|v| v.to_str())
            .is_none_or(|v| !v.eq_ignore_ascii_case(&snapshot.extension))
    {
        return Err(format!(
            "Choose an absolute .{} destination for this recovery copy",
            snapshot.extension
        ));
    }
    let private = Path::new(
        snapshot
            .output
            .path
            .as_deref()
            .ok_or("Recovery path unavailable")?,
    );
    refuse_source_overwrite(private, destination)?;
    // A source that was moved, deleted or unmounted cannot be overwritten,
    // and the copy is then the only way back to the edit.
    if let Some(source) = snapshot.output.content["sourcePath"]
        .as_str()
        .map(Path::new)
        .filter(|source| source.exists())
    {
        refuse_source_overwrite(source, destination)?;
    }
    let mut attempt = serde_json::json!({"id":uuid::Uuid::new_v4().to_string(),"path":destination.to_string_lossy(),"status":"pending","sha256":expected});
    copy_receipt(thread, id, expected, &attempt, true)?;
    let published = publish_artifact_with_validation(
        destination,
        ArtifactPublication::NewVersion,
        Some(private),
        |staging| std::fs::write(staging, &snapshot.bytes).map_err(|e| e.to_string()),
        |candidate| {
            if candidate == destination {
                Ok(())
            } else {
                Err("That destination already exists. Choose an unused filename; no existing file was replaced.".into())
            }
        },
    );
    match published {
        Ok((path, ())) => {
            attempt["status"] = serde_json::json!("saved");
            let warning=copy_receipt(thread,id,expected,&attempt,false).err().map(|e|format!("The copy was saved, but its recovery receipt could not be updated: {e}. Keep the saved path."));
            Ok((path.to_string_lossy().into_owned(), warning))
        }
        Err(error) => {
            attempt["status"] = serde_json::json!("failed");
            let receipt_error = copy_receipt(thread, id, expected, &attempt, false).err();
            Err(match receipt_error {
                Some(e) => format!("{error}; the attempt receipt is unconfirmed: {e}"),
                None => error,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cleanup_spares_the_fork_a_user_edited_beside_a_copy() {
        let dir = tempfile::tempdir().unwrap();
        let keep = dir.path().join("recovery-0123456789abcdef.docx");
        let superseded = dir.path().join("recovery-fedcba9876543210.docx");
        let fork = dir.path().join("recovery-fedcba9876543210_v02.docx");
        for path in [&keep, &superseded, &fork] {
            std::fs::write(path, b"bytes").unwrap();
        }
        remove_superseded(dir.path(), &keep);
        assert!(keep.exists());
        assert!(!superseded.exists());
        assert!(fork.exists(), "the user's edited fork was deleted");
    }

    #[test]
    fn copies_are_private_immutable_and_idempotent_without_source_replacement() {
        let root = tempfile::tempdir().unwrap();
        let d = root.path().join("agent-drafts/docx/synthetic");
        let p = d.join("recovery.docx");
        retain_bytes(root.path(), &d, &p, b"first").unwrap();
        retain_bytes(root.path(), &d, &p, b"first").unwrap();
        assert!(retain_bytes(root.path(), &d, &p, b"second").is_err());
        assert_eq!(std::fs::read(&p).unwrap(), b"first");
        assert_ne!(identity("a", "bc"), identity("ab", "c"));
        assert_ne!(identity("run1", "same"), identity("run2", "same"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }
    #[cfg(unix)]
    #[test]
    fn draft_directories_refuse_symlink_escape() {
        let root = tempfile::tempdir().unwrap();
        let foreign = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(foreign.path(), root.path().join("agent-drafts")).unwrap();
        let d = root.path().join("agent-drafts/docx/synthetic");
        assert!(retain_bytes(root.path(), &d, &d.join("recovery.docx"), b"draft").is_err());
        assert_eq!(std::fs::read_dir(foreign.path()).unwrap().count(), 0);
    }
    fn document_bytes(text: &str) -> Vec<u8> {
        use crate::glass_docx::{DocxCreateSpec, DocxDocument, DocxNewParagraph};
        DocxDocument::create(&DocxCreateSpec {
            paragraphs: vec![DocxNewParagraph {
                text: text.into(),
                style: None,
            }],
            ..Default::default()
        })
        .unwrap()
        .source_bytes()
        .to_vec()
    }
    #[test]
    fn crash_before_discovery_preserves_old_copy_and_acknowledged_copy_survives_reopen() {
        for phase in ["before_ledger", "after_ack"] {
            for repeat in 0..3 {
                let root = tempfile::Builder::new()
                    .prefix("glasswork-docx-draft-crash-")
                    .tempdir()
                    .unwrap()
                    .keep();
                std::fs::write(root.join("phase"), phase).unwrap();
                crate::test_process::kill_at_checkpoint(
                    "agent::document_drafts::tests::draft_crash_child",
                    &root,
                );
                let db = rusqlite::Connection::open(root.join("glasswork.db")).unwrap();
                let (path,status,content): (String,String,String) = db.query_row("SELECT path,status,content_json FROM thread_outputs WHERE kind='docx_draft'",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
                assert_eq!(status, "unexported");
                let expected = document_bytes("Retained first");
                assert_eq!(std::fs::read(&path).unwrap(), expected);
                let receipt: serde_json::Value = serde_json::from_str(&content).unwrap();
                assert_eq!(
                    receipt["sha256"],
                    format!("{:x}", Sha256::digest(&expected))
                );
                assert_eq!(
                    std::fs::read(root.join("source.docx")).unwrap(),
                    document_bytes("Original")
                );
                assert_eq!(std::fs::read(root.join("unrelated.txt")).unwrap(), b"keep");
                assert_eq!(
                    db.query_row(
                        "SELECT count(*) FROM thread_outputs WHERE kind='docx_draft'",
                        [],
                        |r| r.get::<_, i64>(0)
                    )
                    .unwrap(),
                    1
                );
                println!(
                    "DOCX_DRAFT_CRASH_EVIDENCE {} {} {}",
                    phase,
                    repeat,
                    root.display()
                );
            }
        }
    }
    #[test]
    #[ignore = "bounded isolated child for durable DOCX recovery"]
    fn draft_crash_child() {
        use crate::conversation::store::*;
        let root = PathBuf::from(std::env::var_os("GLASSWORK_CRASH_FIXTURE").unwrap());
        crate::storage::db::init_with_connection(
            rusqlite::Connection::open(root.join("glasswork.db")).unwrap(),
        )
        .unwrap();
        let thread = create_thread(CreateThreadInput {
            project_id: None,
            title: None,
            mode: Some("work".into()),
        })
        .unwrap();
        let message = append_message(AppendMessageInput {
            id: None,
            thread_id: thread.id.clone(),
            project_id: None,
            parent_message_id: None,
            use_active_leaf_parent: true,
            role: "user".into(),
            mode: "work".into(),
            content: "Synthetic recovery".into(),
            content_format: None,
            status: None,
            source: "user".into(),
            created_at: None,
            run_id: None,
            retry_of_message_id: None,
            metadata: serde_json::json!({}),
        })
        .unwrap();
        let run = start_run(StartRunInput {
            id: None,
            thread_id: thread.id.clone(),
            project_id: None,
            user_message_id: message.id,
            mode: "work".into(),
            provider: None,
            model: None,
            retry_of_run_id: None,
            metadata: serde_json::json!({}),
        })
        .unwrap();
        if root.join("pptx-case").exists() {
            let first = include_bytes!("../../fixtures/slides/report.pptx");
            let later = include_bytes!("../../fixtures/slides/charts.pptx");
            std::fs::write(root.join("source.pptx"), first).unwrap();
            retain_pptx(
                &root,
                &thread.id,
                &run.id,
                "pptx-handle",
                Some("source.pptx"),
                first,
            )
            .unwrap();
            if std::fs::read_to_string(root.join("phase")).unwrap() == "before_ledger" {
                std::env::set_var("GLASSWORK_DOCUMENT_DRAFT_CRASH_PHASE", "before_ledger");
                retain_pptx(
                    &root,
                    &thread.id,
                    &run.id,
                    "pptx-handle",
                    Some("source.pptx"),
                    later,
                )
                .unwrap();
            }
            crate::test_process::checkpoint(&root);
        }
        std::fs::write(root.join("source.docx"), document_bytes("Original")).unwrap();
        std::fs::write(root.join("unrelated.txt"), b"keep").unwrap();
        retain(
            &root,
            &thread.id,
            &run.id,
            "handle",
            Some("source.docx"),
            &document_bytes("Retained first"),
        )
        .unwrap();
        if std::fs::read_to_string(root.join("phase")).unwrap() == "before_ledger" {
            std::env::set_var("GLASSWORK_DOCUMENT_DRAFT_CRASH_PHASE", "before_ledger");
            retain(
                &root,
                &thread.id,
                &run.id,
                "handle",
                Some("source.docx"),
                &document_bytes("Later candidate"),
            )
            .unwrap();
        }
        crate::test_process::checkpoint(&root);
    }
    #[test]
    fn interrupted_pptx_checkpoint_preserves_the_last_acknowledged_copy() {
        for phase in ["before_ledger", "after_ack"] {
            let root = tempfile::tempdir().unwrap();
            std::fs::write(root.path().join("pptx-case"), b"pptx").unwrap();
            std::fs::write(root.path().join("phase"), phase).unwrap();
            crate::test_process::kill_at_checkpoint(
                "agent::document_drafts::tests::draft_crash_child",
                root.path(),
            );
            let db = rusqlite::Connection::open(root.path().join("glasswork.db")).unwrap();
            let (path, status): (String, String) = db
                .query_row(
                    "SELECT path,status FROM thread_outputs WHERE kind='pptx_draft'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            let bytes = include_bytes!("../../fixtures/slides/report.pptx");
            assert_eq!(status, "unexported");
            assert_eq!(std::fs::read(path).unwrap(), bytes);
            assert_eq!(
                std::fs::read(root.path().join("source.pptx")).unwrap(),
                bytes
            );
            assert_eq!(
                db.query_row(
                    "SELECT COUNT(*) FROM thread_outputs WHERE kind='pptx_draft'",
                    [],
                    |r| r.get::<_, u32>(0)
                )
                .unwrap(),
                1
            );
        }
    }

    #[test]
    fn pptx_recovery_survives_run_loss_and_preserves_ownership_and_sources() {
        let fixture = copy_fixture();
        let bytes = include_bytes!("../../fixtures/slides/report.pptx");
        let source = fixture.root.path().join("source.pptx");
        std::fs::write(&source, bytes).unwrap();
        let path = retain_pptx(
            fixture.root.path(),
            &fixture.thread,
            &fixture.run,
            "pptx-handle",
            source.to_str(),
            bytes,
        )
        .unwrap();
        let id = format!(
            "out_pptx_draft_{}",
            identity_for(DraftFormat::Pptx, &fixture.run, "pptx-handle")
        );
        let hash = format!("{:x}", Sha256::digest(bytes));
        // Recovery depends only on the persisted receipt and bytes; no tool server.
        let snapshot = load_snapshot(fixture.root.path(), &fixture.thread, &id, &hash).unwrap();
        assert_eq!(snapshot.bytes, bytes);
        assert_eq!(snapshot.extension, "pptx");
        assert!(load_snapshot(fixture.root.path(), "another-thread", &id, &hash).is_err());
        assert!(save_copy(fixture.root.path(), &fixture.thread, &id, &hash, &source).is_err());
        let destination = fixture.root.path().join("recovered.pptx");
        save_copy(
            fixture.root.path(),
            &fixture.thread,
            &id,
            &hash,
            &destination,
        )
        .unwrap();
        assert_eq!(std::fs::read(destination).unwrap(), bytes);
        assert_eq!(std::fs::read(&source).unwrap(), bytes);
        assert_eq!(std::fs::read(path).unwrap(), bytes);
        mark_pptx_published(&fixture.run, "pptx-handle", &"0".repeat(64)).unwrap();
        let output = store::list_thread_outputs(&fixture.thread)
            .unwrap()
            .into_iter()
            .find(|o| o.id == id)
            .unwrap();
        assert_eq!(output.status, "unexported");
        mark_pptx_published(&fixture.run, "pptx-handle", &hash).unwrap();
        assert!(store::list_thread_outputs(&fixture.thread)
            .unwrap()
            .into_iter()
            .any(|o| o.id == id && o.status == "published"));
    }

    struct CopyFixture {
        root: tempfile::TempDir,
        thread: String,
        run: String,
        id: String,
        hash: String,
        bytes: Vec<u8>,
    }
    fn copy_fixture() -> CopyFixture {
        use crate::conversation::store::*;
        static INIT: std::sync::Once = std::sync::Once::new();
        INIT.call_once(|| {
            if let Err(error) = crate::storage::db::init_with_connection(
                rusqlite::Connection::open_in_memory().unwrap(),
            ) {
                assert_eq!(error.to_string(), "Database already initialized");
            }
            crate::storage::db::with_db(|c| {
                Ok(c.query_row("SELECT 1", [], |r| r.get::<_, i64>(0))?)
            })
            .unwrap();
        });
        let root = tempfile::tempdir().unwrap();
        let thread = create_thread(CreateThreadInput {
            project_id: None,
            title: None,
            mode: Some("work".into()),
        })
        .unwrap();
        let message = append_message(AppendMessageInput {
            id: None,
            thread_id: thread.id.clone(),
            project_id: None,
            parent_message_id: None,
            use_active_leaf_parent: true,
            role: "user".into(),
            mode: "work".into(),
            content: "Copy recovery fixture".into(),
            content_format: None,
            status: None,
            source: "user".into(),
            created_at: None,
            run_id: None,
            retry_of_message_id: None,
            metadata: serde_json::json!({}),
        })
        .unwrap();
        let run = start_run(StartRunInput {
            id: None,
            thread_id: thread.id.clone(),
            project_id: None,
            user_message_id: message.id,
            mode: "work".into(),
            provider: None,
            model: None,
            retry_of_run_id: None,
            metadata: serde_json::json!({}),
        })
        .unwrap();
        let bytes = document_bytes("Retained content");
        std::fs::write(root.path().join("source.docx"), document_bytes("Original")).unwrap();
        retain(
            root.path(),
            &thread.id,
            &run.id,
            "handle",
            Some(root.path().join("source.docx").to_str().unwrap()),
            &bytes,
        )
        .unwrap();
        CopyFixture {
            root,
            thread: thread.id,
            run: run.id.clone(),
            id: format!("out_docx_draft_{}", identity(&run.id, "handle")),
            hash: format!("{:x}", Sha256::digest(&bytes)),
            bytes,
        }
    }
    #[test]
    fn one_copy_per_handle_and_none_after_the_thread_is_deleted() {
        let fixture = copy_fixture();
        retain(
            fixture.root.path(),
            &fixture.thread,
            &fixture.run,
            "handle",
            None,
            &document_bytes("A later edit"),
        )
        .unwrap();
        let root = fixture.root.path();
        let directory = root
            .join("agent-drafts/docx")
            .join(fixture.id.strip_prefix("out_docx_draft_").unwrap());
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 1);
        // Reopen a file-backed ledger after a failed delete. Its output row
        // must still identify the private directory for the retry.
        let db = root.join("ledger.sqlite");
        crate::storage::db::with_db(|conn| {
            conn.execute("VACUUM INTO ?1", [db.to_str().unwrap()])?;
            Ok(())
        })
        .unwrap();
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute("INSERT INTO sessions(id,name,session_type,provider_type,provider_model,status,created_at,last_activity_at)
                       VALUES (?1,'Test','chat','test','test','idle','','')", [&fixture.thread]).unwrap();
        conn.execute(
            "INSERT INTO file_changes(session_id,file_path,change_type,recorded_at)
                       VALUES (?1,'example.txt','added',0)",
            [&fixture.thread],
        )
        .unwrap();
        drop(conn);
        let saved = directory.with_extension("saved");
        std::fs::rename(&directory, &saved).unwrap();
        std::fs::write(&directory, b"blocked").unwrap();
        let delete = || {
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.execute_batch("PRAGMA foreign_keys=ON").unwrap();
            use crate::storage::sessions::{remove_session_conn, ThreadRemoval};
            remove_session_conn(
                &conn,
                &fixture.thread,
                Some(ThreadRemoval::Purge),
                Some(root),
            )
        };
        assert!(delete()
            .unwrap_err()
            .to_string()
            .contains("Invalid private draft directory"));
        let counts = || {
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.query_row(
                "SELECT (SELECT COUNT(*) FROM sessions WHERE id=?1),
                (SELECT COUNT(*) FROM file_changes WHERE session_id=?1),
                (SELECT COUNT(*) FROM thread_outputs WHERE thread_id=?1)",
                [&fixture.thread],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                },
            )
            .unwrap()
        };
        assert_eq!(counts(), (1, 1, 1));
        std::fs::remove_file(&directory).unwrap();
        std::fs::rename(saved, &directory).unwrap();
        delete().unwrap();
        assert_eq!(counts(), (0, 0, 0));
        assert!(!directory.exists());
        assert!(fixture.root.path().join("source.docx").exists());
    }
    #[test]
    fn copy_saves_exact_bytes_and_receipt_without_replacing_existing_files() {
        let f = copy_fixture();
        let destination = f.root.path().join("chosen.docx");
        std::fs::write(&destination, b"unrelated existing file").unwrap();
        assert!(save_copy(f.root.path(), &f.thread, &f.id, &f.hash, &destination).is_err());
        assert_eq!(
            std::fs::read(&destination).unwrap(),
            b"unrelated existing file"
        );
        assert!(save_copy(
            f.root.path(),
            &f.thread,
            &f.id,
            &f.hash,
            &f.root.path().join("source.docx")
        )
        .is_err());
        let chosen = f.root.path().join("recovered.docx");
        let (saved, warning) =
            save_copy(f.root.path(), &f.thread, &f.id, &f.hash, &chosen).unwrap();
        assert!(warning.is_none());
        assert_eq!(Path::new(&saved), chosen);
        assert_eq!(std::fs::read(&chosen).unwrap(), f.bytes);
        assert_eq!(
            std::fs::read(f.root.path().join("source.docx")).unwrap(),
            document_bytes("Original")
        );
        let output = store::list_thread_outputs(&f.thread)
            .unwrap()
            .into_iter()
            .find(|o| o.id == f.id)
            .unwrap();
        assert_eq!(output.status, "unexported");
        assert_eq!(output.content["copyAttempt"]["status"], "saved");
        assert_eq!(output.content["copyAttempt"]["path"], saved);
        let actor=crate::storage::db::with_db(|c|Ok(c.query_row("SELECT actor FROM conversation_ledger_events WHERE thread_id=?1 ORDER BY sequence DESC LIMIT 1",[&f.thread],|r|r.get::<_,String>(0))?)).unwrap();
        assert_eq!(actor, "user");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(chosen).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }
    #[test]
    fn copy_saves_after_the_original_is_gone() {
        let f = copy_fixture();
        std::fs::remove_file(f.root.path().join("source.docx")).unwrap();
        let chosen = f.root.path().join("recovered.docx");
        save_copy(f.root.path(), &f.thread, &f.id, &f.hash, &chosen).unwrap();
        assert_eq!(std::fs::read(&chosen).unwrap(), f.bytes);
    }
    #[test]
    fn copy_checks_identity_hash_and_stale_revision_before_any_write() {
        let f = copy_fixture();
        let dest = f.root.path().join("never.docx");
        assert!(save_copy(f.root.path(), "other-thread", &f.id, &f.hash, &dest).is_err());
        assert!(save_copy(f.root.path(), &f.thread, &f.id, &"0".repeat(64), &dest).is_err());
        let snapshot = load_snapshot(f.root.path(), &f.thread, &f.id, &f.hash).unwrap();
        let path = PathBuf::from(snapshot.output.path.unwrap());
        std::fs::write(&path, b"synthetic corrupted bytes").unwrap();
        assert!(save_copy(f.root.path(), &f.thread, &f.id, &f.hash, &dest).is_err());
        assert!(!dest.exists());
        assert_eq!(
            std::fs::read(f.root.path().join("source.docx")).unwrap(),
            document_bytes("Original")
        );
    }
    #[test]
    fn newer_draft_and_copy_attempt_survive_late_receipts() {
        let f = copy_fixture();
        let first = serde_json::json!({"id":"first","path":"/synthetic/first.docx","status":"pending","sha256":f.hash});
        copy_receipt(&f.thread, &f.id, &f.hash, &first, true).unwrap();
        let newer = document_bytes("Newer working content");
        let newer_hash = format!("{:x}", Sha256::digest(&newer));
        retain(
            f.root.path(),
            &f.thread,
            &f.run,
            "handle",
            Some(f.root.path().join("source.docx").to_str().unwrap()),
            &newer,
        )
        .unwrap();
        let mut saved = first.clone();
        saved["status"] = serde_json::json!("saved");
        copy_receipt(&f.thread, &f.id, &f.hash, &saved, false).unwrap();
        let output = store::list_thread_outputs(&f.thread)
            .unwrap()
            .into_iter()
            .find(|o| o.id == f.id)
            .unwrap();
        assert_eq!(output.content["sha256"], newer_hash);
        assert_eq!(output.content["copyAttempt"]["sha256"], f.hash);
        let second = serde_json::json!({"id":"second","path":"/synthetic/second.docx","status":"pending","sha256":newer_hash});
        copy_receipt(&f.thread, &f.id, &newer_hash, &second, true).unwrap();
        assert!(copy_receipt(&f.thread, &f.id, &f.hash, &saved, false).is_err());
        let output = store::list_thread_outputs(&f.thread)
            .unwrap()
            .into_iter()
            .find(|o| o.id == f.id)
            .unwrap();
        assert_eq!(output.content["copyAttempt"]["id"], "second");
        assert_eq!(output.content["sha256"], newer_hash);
        assert!(save_copy(
            f.root.path(),
            &f.thread,
            &f.id,
            &f.hash,
            &f.root.path().join("stale.docx")
        )
        .is_err());
        assert!(!f.root.path().join("stale.docx").exists());
    }
    #[test]
    fn publication_only_clears_the_matching_working_revision() {
        let f = copy_fixture();
        mark_published(&f.run, "handle", &f.hash).unwrap();
        assert_eq!(
            store::list_thread_outputs(&f.thread).unwrap()[0].status,
            "published"
        );
        let newer = document_bytes("New unsaved revision");
        let hash = format!("{:x}", Sha256::digest(&newer));
        retain(f.root.path(), &f.thread, &f.run, "handle", None, &newer).unwrap();
        mark_published(&f.run, "handle", &f.hash).unwrap();
        assert_eq!(
            store::list_thread_outputs(&f.thread).unwrap()[0].status,
            "unexported"
        );
        mark_published(&f.run, "handle", &hash).unwrap();
        assert_eq!(
            store::list_thread_outputs(&f.thread).unwrap()[0].status,
            "published"
        );
    }
}
