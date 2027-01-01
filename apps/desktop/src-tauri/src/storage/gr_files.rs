//! The files side of GR sources: uploads are materialized as real
//! files in the project's sources directory, so filesystem tools, GR book
//! retrieval, and the user's file manager all see one corpus. This module
//! owns that decision — where the directory lives, how name collisions
//! resolve, and when a materialized file may be deleted.
//!
//! Identity vs bytes: for local uploads and pasted text the materialized
//! path IS the source locator. Web sources keep their URL as the locator
//! (citations, re-add dedup, and domain policy all key on it) and record
//! their snapshot file in `metadata.materialized_path` instead.

use std::path::{Path, PathBuf};

/// The directory that owns a project's source bytes:
/// `<working_directory>/sources`, or an app-managed per-project folder when
/// the project has no directory. Created on first use with a self-ignoring
/// `.gitignore` so source files never pollute a project's repository.
pub(crate) fn sources_dir(project_id: &str) -> Result<PathBuf, String> {
    let dir = resolve_sources_dir(project_id)?;
    ensure_sources_dir(&dir)?;
    Ok(dir)
}

/// [`sources_dir`] without creating anything — for deletion and exclusion
/// paths, which must never conjure the directory they are inspecting.
pub(crate) fn resolve_sources_dir(project_id: &str) -> Result<PathBuf, String> {
    let project = crate::storage::projects::get_project(project_id)
        .map_err(|error| format!("Failed to load project for source storage: {error}"))?
        .ok_or_else(|| format!("Project {project_id} not found"))?;
    Ok(sources_dir_for(&project.working_directory, project_id))
}

/// Pure placement policy, split from the DB lookup for tests.
fn sources_dir_for(working_directory: &str, project_id: &str) -> PathBuf {
    let trimmed = working_directory.trim();
    if trimmed.is_empty() {
        // Same base convention as the per-session agent workspaces.
        let base = dirs::data_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(std::env::temp_dir);
        base.join(crate::identity::NAME)
            .join("projects")
            .join(project_id)
            .join("sources")
    } else {
        Path::new(trimmed).join("sources")
    }
}

fn ensure_sources_dir(dir: &Path) -> Result<(), String> {
    // Only a directory WE create gets the self-ignoring .gitignore. If the
    // user already had a sources/ folder, silently changing its git
    // semantics is not ours to do — their tracking setup stands.
    let created_by_us = !dir.exists();
    std::fs::create_dir_all(dir)
        .map_err(|error| format!("Could not create sources folder {}: {error}", dir.display()))?;
    if created_by_us {
        let gitignore = dir.join(".gitignore");
        if !gitignore.exists() {
            // "*" matches .gitignore itself, but git still honors an ignored
            // ignore file's rules — the standard self-ignoring-folder trick.
            std::fs::write(&gitignore, "*\n")
                .map_err(|error| format!("Could not write {}: {error}", gitignore.display()))?;
        }
    }
    Ok(())
}

/// Copy an uploaded file into the project's sources directory and return
/// the copy's path. Re-adding a byte-identical file reuses the existing
/// copy, so canonical-locator dedup keeps collapsing re-adds; a different
/// file that happens to share the name gets a " (2)"-style suffix instead
/// of overwriting anything.
pub(crate) fn materialize_copy(project_id: &str, original: &Path) -> Result<PathBuf, String> {
    let dir = sources_dir(project_id)?;
    let bytes = std::fs::read(original).map_err(|error| {
        format!(
            "Could not read {}: {}",
            original.display(),
            crate::utils::describe_read_error(&error)
        )
    })?;
    let name = original
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("source");
    // Re-adding the SAME original file is a refresh, not a collision:
    // overwrite that source's copy in place so the source updates instead
    // of forking a "name (2)" twin next to a stale one. "Same" is decided
    // by recorded upload origin, never by basename alone — a different
    // document that merely shares the name (another folder's report.pdf, a
    // pasted note that materialized under this title) must get a suffix,
    // not silently replace someone else's bytes.
    let claimed = dir.join(name);
    let claimed_text = claimed.to_string_lossy().into_owned();
    if std::fs::read(&claimed)
        .map(|existing| existing == bytes)
        .unwrap_or(false)
    {
        return Ok(claimed);
    }
    let owner = crate::storage::gr::find_source_by_canonical_locator(project_id, &claimed_text)
        .map_err(|error| format!("Failed to check existing sources: {error}"))?;
    let same_origin = owner
        .as_ref()
        .and_then(|source| source.metadata.as_ref())
        .is_some_and(|metadata| {
            metadata.provider.as_deref() == Some(UPLOAD_PROVIDER)
                && metadata.external_item_id.as_deref() == Some(original.to_string_lossy().as_ref())
        });
    if owner.is_some() && same_origin {
        overwrite_atomically(&dir, &claimed, &bytes)?;
        return Ok(claimed);
    }
    materialize_bytes_into(&dir, name, &bytes)
}

/// Provenance marker for sources created from a picked local file; the
/// original path is recorded as the external item id so a re-add of the
/// same file is recognized as a refresh of that source.
pub(crate) const UPLOAD_PROVIDER: &str = "upload";

/// Replace an existing materialized file's bytes via sibling-temp + rename,
/// so readers never observe a truncated file. The temp name is unique and
/// dot-prefixed, so it can never collide with (and truncate) another
/// source's claimable file name.
fn overwrite_atomically(dir: &Path, dest: &Path, bytes: &[u8]) -> Result<(), String> {
    let temp = dir.join(format!(".glasswork-{}.tmp", uuid::Uuid::new_v4()));
    std::fs::write(&temp, bytes)
        .map_err(|error| format!("Could not write {}: {error}", temp.display()))?;
    crate::utils::commit_sibling_temp_file(&temp, dest).map_err(|error| {
        let _ = std::fs::remove_file(&temp);
        format!("Could not replace {}: {error}", dest.display())
    })
}

/// Write text content — a pasted note, a web-page snapshot — as a file in
/// the project's sources directory. Same reuse/suffix rules as uploads.
pub(crate) fn materialize_text(
    project_id: &str,
    file_name: &str,
    body: &str,
) -> Result<PathBuf, String> {
    let dir = sources_dir(project_id)?;
    materialize_bytes_into(&dir, file_name, body.as_bytes())
}

/// A filesystem-safe file name derived from a source title. Path
/// separators and control characters are dropped; empty results fall back
/// to "source".
pub(crate) fn safe_file_name(title: &str, extension: &str) -> String {
    let cleaned = title
        .chars()
        .map(|ch| match ch {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => ' ',
            _ if (ch as u32) < 32 => ' ',
            _ => ch,
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let stem: String = cleaned.chars().take(80).collect();
    let stem = stem.trim().trim_matches('.').to_string();
    let stem = if stem.is_empty() {
        "source".to_string()
    } else {
        stem
    };
    if extension.is_empty() {
        stem
    } else {
        format!("{stem}.{extension}")
    }
}

/// Best-effort removal of a materialized file when its source is deleted.
/// Refuses to touch anything outside the project's sources directory, so
/// reference-style locators (a user's own file, a URL) pass through as
/// no-ops. Errors are swallowed: deleting a source must never fail because
/// its snapshot file is already gone.
pub(crate) fn remove_materialized(project_id: &str, path_text: &str) {
    let trimmed = path_text.trim();
    if trimmed.is_empty() {
        return;
    }
    let candidate = Path::new(trimmed);
    if !candidate.is_absolute() {
        return;
    }
    let Ok(dir) = resolve_sources_dir(project_id) else {
        return;
    };
    let (Ok(canonical_dir), Ok(canonical_candidate)) =
        (dir.canonicalize(), candidate.canonicalize())
    else {
        return;
    };
    if canonical_candidate.starts_with(&canonical_dir) && canonical_candidate != canonical_dir {
        let _ = std::fs::remove_file(&canonical_candidate);
    }
}

/// Remove the app-managed fallback storage for a deleted project. Only the
/// app-data tree is touched: a visible `<working_directory>/sources` folder
/// is user-reachable in their file manager, and deleting a project in the
/// app must not destroy files the user can see and may still want.
pub(crate) fn cleanup_app_managed_storage(project_id: &str) {
    // The id lands in a filesystem path that gets remove_dir_all'd; refuse
    // anything that is not a plain single-segment identifier, and require
    // the resolved target to sit strictly inside the projects base. IPC
    // input is untrusted here.
    let trimmed = project_id.trim();
    if trimmed.is_empty()
        || trimmed.contains(['/', '\\'])
        || trimmed.contains("..")
        || trimmed.starts_with('.')
    {
        return;
    }
    let Some(base) = dirs::data_dir().or_else(dirs::home_dir) else {
        return;
    };
    let projects_base = base.join(crate::identity::NAME).join("projects");
    let dir = projects_base.join(trimmed);
    let (Ok(canonical_base), Ok(canonical_dir)) =
        (projects_base.canonicalize(), dir.canonicalize())
    else {
        return;
    };
    if canonical_dir.starts_with(&canonical_base) && canonical_dir != canonical_base {
        let _ = std::fs::remove_dir_all(&canonical_dir);
    }
}

fn materialize_bytes_into(dir: &Path, desired_name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let (stem, extension) = match desired_name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => {
            (stem.to_string(), Some(ext.to_string()))
        }
        _ => (desired_name.to_string(), None),
    };
    for index in 1..1000u32 {
        let file_name = match (&extension, index) {
            (Some(ext), 1) => format!("{stem}.{ext}"),
            (Some(ext), n) => format!("{stem} ({n}).{ext}"),
            (None, 1) => stem.clone(),
            (None, n) => format!("{stem} ({n})"),
        };
        let candidate = dir.join(file_name);
        // create_new is the atomic claim: concurrent ingests of same-named
        // files race here, and exactly one wins each name — the loser sees
        // AlreadyExists and moves on to compare-or-suffix instead of
        // truncating the winner's bytes.
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(mut file) => {
                use std::io::Write as _;
                file.write_all(bytes)
                    .map_err(|error| format!("Could not write {}: {error}", candidate.display()))?;
                return Ok(candidate);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => {
                return Err(format!("Could not write {}: {error}", candidate.display()));
            }
        }
        if std::fs::read(&candidate)
            .map(|existing| existing == bytes)
            .unwrap_or(false)
        {
            return Ok(candidate);
        }
    }
    Err(format!(
        "Could not find a free name for {desired_name} in {}",
        dir.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn placement_uses_project_folder_or_app_fallback() {
        let with_folder = sources_dir_for("/tmp/my-project", "p1");
        assert_eq!(with_folder, Path::new("/tmp/my-project").join("sources"));
        let fallback = sources_dir_for("   ", "p1");
        let folder = if cfg!(any(debug_assertions, dev)) {
            "GlassWork Dev"
        } else {
            "GlassWork"
        };
        assert!(fallback.ends_with(Path::new(folder).join("projects/p1/sources")));
    }

    #[test]
    fn materialize_reuses_identical_bytes_and_suffixes_conflicts() {
        let root = tempdir().expect("tempdir");
        let dir = root.path().join("sources");
        ensure_sources_dir(&dir).expect("ensure");
        // We created the directory, so it self-ignores.
        assert_eq!(
            std::fs::read_to_string(dir.join(".gitignore")).expect("gitignore"),
            "*\n"
        );

        let first = materialize_bytes_into(&dir, "report.pdf", b"alpha").expect("first");
        assert_eq!(first, dir.join("report.pdf"));
        // Same name, same bytes: reuse, no duplicate.
        let again = materialize_bytes_into(&dir, "report.pdf", b"alpha").expect("again");
        assert_eq!(again, first);
        // Same name, different bytes: suffixed, original untouched.
        let other = materialize_bytes_into(&dir, "report.pdf", b"beta").expect("other");
        assert_eq!(other, dir.join("report (2).pdf"));
        assert_eq!(std::fs::read(&first).expect("read"), b"alpha");
    }

    #[test]
    fn a_preexisting_sources_dir_keeps_its_git_semantics() {
        // The user already had sources/ — we must not inject an ignore file
        // that changes how git treats THEIR directory.
        let root = tempdir().expect("tempdir");
        let dir = root.path().join("sources");
        std::fs::create_dir_all(&dir).expect("user creates dir");
        ensure_sources_dir(&dir).expect("ensure");
        assert!(!dir.join(".gitignore").exists());
    }

    #[test]
    fn overwrite_atomically_replaces_bytes_in_place() {
        let root = tempdir().expect("tempdir");
        let dir = root.path().join("sources");
        ensure_sources_dir(&dir).expect("ensure");
        let path = materialize_bytes_into(&dir, "doc.md", b"v1").expect("write");
        overwrite_atomically(&dir, &path, b"v2 with more content").expect("overwrite");
        assert_eq!(std::fs::read(&path).expect("read"), b"v2 with more content");
        // No temp files left behind.
        let leftovers = std::fs::read_dir(&dir)
            .expect("read dir")
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .count();
        assert_eq!(leftovers, 0);
    }

    #[test]
    fn safe_file_names_strip_separators_and_fall_back() {
        assert_eq!(
            safe_file_name("Q2: revenue/costs?", "md"),
            "Q2 revenue costs.md"
        );
        assert_eq!(safe_file_name("   ", "md"), "source.md");
        assert_eq!(safe_file_name("...", "md"), "source.md");
    }

    #[test]
    fn removal_refuses_paths_outside_the_sources_dir() {
        let dir = tempdir().expect("tempdir");
        let sources = dir.path().join("sources");
        ensure_sources_dir(&sources).expect("ensure");
        let inside = materialize_bytes_into(&sources, "note.md", b"body").expect("inside");
        let outside = dir.path().join("precious.txt");
        std::fs::write(&outside, b"keep me").expect("write outside");

        // Simulate the guard logic directly (project lookup needs a DB).
        let canonical_dir = sources.canonicalize().expect("canon dir");
        for (path, expect_delete) in [(&inside, true), (&outside, false)] {
            let canonical = path.canonicalize().expect("canon");
            let allowed = canonical.starts_with(&canonical_dir) && canonical != canonical_dir;
            assert_eq!(allowed, expect_delete, "{}", path.display());
        }
    }
}
