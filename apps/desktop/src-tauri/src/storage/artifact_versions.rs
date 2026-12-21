use super::db::with_db;
use calamine::Reader;
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactVersionRecord {
    pub id: String,
    pub project_id: Option<String>,
    pub session_id: Option<String>,
    pub task_id: Option<String>,
    pub surface: String,
    pub artifact_type: String,
    pub version_type: String,
    pub title: String,
    pub path: String,
    pub source_path: Option<String>,
    pub version_number: Option<i64>,
    pub file_size: Option<i64>,
    pub content_hash: Option<String>,
    pub preview_text: Option<String>,
    pub thumbnail_path: Option<String>,
    pub metadata_json: String,
    pub created_at: i64,
}

#[derive(Debug, Clone)]
pub struct RecordArtifactVersionInput {
    pub project_id: Option<String>,
    pub session_id: Option<String>,
    pub task_id: Option<String>,
    pub surface: String,
    pub artifact_type: Option<String>,
    pub version_type: String,
    pub title: Option<String>,
    pub path: String,
    pub source_path: Option<String>,
    pub thumbnail_path: Option<String>,
    pub metadata: serde_json::Value,
}

#[derive(Debug, Clone, Default)]
pub struct ArtifactVersionFilter {
    pub project_id: Option<String>,
    pub session_id: Option<String>,
    pub task_id: Option<String>,
    pub path: Option<String>,
    pub limit: Option<usize>,
}

pub fn record_file_version(
    input: RecordArtifactVersionInput,
) -> Result<ArtifactVersionRecord, Box<dyn std::error::Error + Send + Sync>> {
    let path = PathBuf::from(input.path.trim());
    if !path.exists() {
        return Err(format!("Document path does not exist: {}", path.display()).into());
    }
    let bytes = std::fs::read(&path)?;
    record_captured_version(input, path, &bytes)
}

fn record_captured_version(
    input: RecordArtifactVersionInput,
    path: PathBuf,
    bytes: &[u8],
) -> Result<ArtifactVersionRecord, Box<dyn std::error::Error + Send + Sync>> {
    let content_hash = sha256_hex(bytes);
    let file_size = Some(bytes.len() as i64);
    let artifact_type = input
        .artifact_type
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| artifact_type_for_path(&path));
    let version_number = version_number_for_path(&path);
    let title = input.title.unwrap_or_else(|| {
        path.file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("Document version")
            .to_string()
    });
    let preview_text = preview_for_bytes(&path, &artifact_type, bytes).ok();
    let metadata_json = serde_json::to_string(&input.metadata)?;
    let now = chrono::Utc::now().timestamp();
    let record = ArtifactVersionRecord {
        id: uuid::Uuid::new_v4().to_string(),
        project_id: input.project_id,
        session_id: input.session_id,
        task_id: input.task_id,
        surface: normalize_surface(input.surface),
        artifact_type,
        version_type: empty_to_default(input.version_type, "auto"),
        title,
        path: path.to_string_lossy().to_string(),
        source_path: input.source_path,
        version_number,
        file_size,
        content_hash: Some(content_hash),
        preview_text,
        thumbnail_path: input.thumbnail_path,
        metadata_json,
        created_at: now,
    };
    with_db(|conn| {
        if let Some(existing) = latest_matching_hash(
            conn,
            &record.path,
            record.session_id.as_deref(),
            record.task_id.as_deref(),
            record.content_hash.as_deref(),
        )? {
            return Ok(existing);
        }
        conn.execute(
            "INSERT INTO artifact_versions (
                id, project_id, session_id, task_id, surface, artifact_type, version_type,
                title, path, source_path, version_number, file_size, content_hash,
                preview_text, thumbnail_path, metadata_json, created_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            rusqlite::params![
                &record.id,
                record.project_id.as_deref(),
                record.session_id.as_deref(),
                record.task_id.as_deref(),
                &record.surface,
                &record.artifact_type,
                &record.version_type,
                &record.title,
                &record.path,
                record.source_path.as_deref(),
                record.version_number,
                record.file_size,
                record.content_hash.as_deref(),
                record.preview_text.as_deref(),
                record.thumbnail_path.as_deref(),
                &record.metadata_json,
                record.created_at,
            ],
        )?;
        Ok(record)
    })
}

pub fn list_versions(
    filter: ArtifactVersionFilter,
) -> Result<Vec<ArtifactVersionRecord>, Box<dyn std::error::Error + Send + Sync>> {
    let limit = filter.limit.unwrap_or(80).clamp(1, 500) as i64;
    with_db(|conn| {
        let mut stmt = conn.prepare(
            "SELECT id, project_id, session_id, task_id, surface, artifact_type, version_type,
                    title, path, source_path, version_number, file_size, content_hash,
                    preview_text, thumbnail_path, metadata_json, created_at
             FROM artifact_versions
             WHERE (?1 IS NULL OR project_id = ?1)
               AND (?2 IS NULL OR session_id = ?2)
               AND (?3 IS NULL OR task_id = ?3)
               AND (?4 IS NULL OR path = ?4 OR source_path = ?4)
             ORDER BY created_at DESC, rowid DESC
             LIMIT ?5",
        )?;
        let rows = stmt.query_map(
            rusqlite::params![
                filter.project_id,
                filter.session_id,
                filter.task_id,
                filter.path,
                limit,
            ],
            row_to_record,
        )?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|error| Box::new(error) as Box<dyn std::error::Error + Send + Sync>)
    })
}

/// Every artifact version owned by one conversation run. Unlike the paged
/// browser query, provenance recovery must see the complete set so multiple
/// model identities cannot be mistaken for one unambiguous scope.
pub fn list_versions_for_task(
    task_id: &str,
) -> Result<Vec<ArtifactVersionRecord>, Box<dyn std::error::Error + Send + Sync>> {
    with_db(|conn| {
        let mut stmt = conn.prepare(
            "SELECT id, project_id, session_id, task_id, surface, artifact_type, version_type,
                    title, path, source_path, version_number, file_size, content_hash,
                    preview_text, thumbnail_path, metadata_json, created_at
             FROM artifact_versions
             WHERE task_id = ?1
             ORDER BY created_at DESC, rowid DESC",
        )?;
        let rows = stmt.query_map([task_id], row_to_record)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|error| Box::new(error) as Box<dyn std::error::Error + Send + Sync>)
    })
}

/// How many distinct files one run reports: the transcript chip row, the
/// next run's continuation context, and Workbench's export promotion all
/// read this many PATHS per run, never this many checkpoint rows. A retry's
/// deliverables replace the earlier selection, so the cap is on distinct
/// paths kept for the chip row, not on selection attempts.
pub const RUN_ARTIFACT_PATH_LIMIT: usize = 12;

/// Explicit selection controls transcript chips, while every write stays in
/// artifact_versions. Only the agent's `artifact_outputs` call writes the
/// selection, and an empty array means the run deliberately delivered no
/// files. An absent key means no selection stands (never made, invalidated
/// by a later save, or a run recorded before selection existed): chips then
/// show every file the run saved.
pub fn select_run_outputs(
    run_id: &str,
    paths: &[PathBuf],
) -> Result<Vec<PathBuf>, Box<dyn std::error::Error + Send + Sync>> {
    with_db(|conn| select_run_outputs_on(conn, run_id, paths))
}

fn select_run_outputs_on(
    conn: &rusqlite::Connection,
    run_id: &str,
    paths: &[PathBuf],
) -> Result<Vec<PathBuf>, Box<dyn std::error::Error + Send + Sync>> {
    if paths.len() > RUN_ARTIFACT_PATH_LIMIT {
        return Err(format!("Select at most {RUN_ARTIFACT_PATH_LIMIT} final files.").into());
    }
    let mut stmt = conn
        .prepare("SELECT DISTINCT path FROM artifact_versions WHERE task_id = ?1 ORDER BY path")?;
    let recorded = stmt
        .query_map([run_id], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    let mut selected = Vec::new();
    for path in paths {
        if !is_versioned_artifact_path(path) {
            return Err(format!(
                "{} cannot be an output chip: only Office, PDF, image and audio files \
                 can. Editable HTML or text sources stay in the trace; omit them.",
                path.display()
            )
            .into());
        }
        let canonical = path
            .canonicalize()
            .map_err(|_| format!("Selected deliverable is missing: {}", path.display()))?;
        if !canonical.is_file() {
            return Err("Selected deliverables must be files.".into());
        }
        let saved = recorded
            .iter()
            .find(|saved| Path::new(saved).canonicalize().ok().as_ref() == Some(&canonical))
            .ok_or_else(|| unrecorded_output_refusal(path, &recorded))?;
        let saved = PathBuf::from(saved);
        if !selected.contains(&saved) {
            selected.push(saved);
        }
    }
    crate::conversation::store::set_run_artifact_outputs_conn(conn, run_id, &selected)?;
    Ok(selected)
}

/// Names what this run saved, so a wrong path is fixed in one call. Only
/// Office, PDF, image and audio saves are recorded, so the answer names
/// those kinds: a run that saved only text files did save files.
fn unrecorded_output_refusal(path: &Path, recorded: &[String]) -> String {
    if recorded.is_empty() {
        return format!(
            "Not an output recorded by this run: {}. This run has saved no Office, PDF, image \
             or audio file, so there is nothing to select.",
            path.display()
        );
    }
    let shown = recorded
        .iter()
        .take(RUN_ARTIFACT_PATH_LIMIT)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    let more = recorded.len().saturating_sub(RUN_ARTIFACT_PATH_LIMIT);
    let tail = if more > 0 {
        format!(" and {more} more")
    } else {
        String::new()
    };
    format!(
        "Not an output recorded by this run: {}. Office, PDF, image and audio files this run \
         saved: {shown}{tail}.",
        path.display()
    )
}

/// Host-side removal of a selection a later save invalidated, so the run's
/// chips fall back to every file it saved. Recorded with the System actor.
pub fn clear_run_outputs(run_id: &str) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    with_db(|conn| crate::conversation::store::clear_run_artifact_outputs_conn(conn, run_id))
}

/// Which of a run's saved files a reader wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RunFiles {
    /// Every file the run saved: continuation context for the next run and
    /// Workbench export promotion. Never filtered by the output selection.
    Saved,
    /// The run's transcript chips: its explicit `artifact_outputs`
    /// selection, or every saved file when no selection stands.
    Chips,
}

/// The newest version of every path each run wrote, grouped by run and
/// newest-first within a run. The one owner of "files this run saved";
/// `files` says whether the run's output selection narrows them to chips.
///
/// Scoped by run id alone: a run id names one conversation run, and the
/// recording session id is the runtime channel, which is not the ledger
/// thread for every surface. The per-path pass runs BEFORE the limit, so a
/// file re-exported many times cannot push another saved file out.
pub fn latest_versions_for_runs(
    run_ids: &[String],
    files: RunFiles,
) -> Result<Vec<ArtifactVersionRecord>, Box<dyn std::error::Error + Send + Sync>> {
    with_db(|conn| latest_versions_for_runs_on(conn, run_ids, files))
}

fn latest_versions_for_runs_on(
    conn: &rusqlite::Connection,
    run_ids: &[String],
    files: RunFiles,
) -> Result<Vec<ArtifactVersionRecord>, Box<dyn std::error::Error + Send + Sync>> {
    if run_ids.is_empty() {
        return Ok(Vec::new());
    }
    let run_ids = serde_json::to_string(run_ids)?;
    // ?3 is whether the run's output selection narrows the rows (chips).
    //
    // `selections` is each run's standing selection, NULL when none stands.
    // GlassWork 1.1.12 and 1.1.13 seeded `[]` from the host at run start and
    // end but recorded it with the Agent actor, which hid every saved file.
    // Only the agent's `artifact_outputs` tool writes a selection, and the
    // ledger sink records that call in `tool_calls` under the same run, so
    // an empty selection counts only when the run's LAST non-failed
    // `artifact_outputs` call (by ledger sequence) passed an empty `paths`
    // list. Otherwise the `[]` came from the host seed — possibly over a
    // later file selection — and the chips fall back to every file.
    let mut stmt = conn.prepare(
        "WITH selections AS (
                 SELECT id AS run_id,
                        CASE
                          WHEN json_type(metadata_json, '$.finalArtifactPaths') = 'array'
                           AND json_array_length(metadata_json, '$.finalArtifactPaths') = 0
                           AND COALESCE((
                             SELECT json_type(tool_calls.input_json, '$.paths') = 'array'
                                AND json_array_length(tool_calls.input_json, '$.paths') = 0
                             FROM tool_calls
                             JOIN run_events ON run_events.id = tool_calls.event_id
                             WHERE tool_calls.run_id = thread_runs.id
                               AND tool_calls.tool_name = 'artifact_outputs'
                               AND tool_calls.status <> 'failed'
                             ORDER BY run_events.sequence DESC
                             LIMIT 1), 0) = 0
                          THEN NULL
                          ELSE json_extract(metadata_json, '$.finalArtifactPaths')
                        END AS selected
                 FROM thread_runs
                 WHERE id IN (SELECT value FROM json_each(?1))
             )
             SELECT id, project_id, session_id, task_id, surface, artifact_type, version_type,
                    title, path, source_path, version_number, file_size, content_hash,
                    preview_text, thumbnail_path, metadata_json, created_at
             FROM (
                 SELECT *, ROW_NUMBER() OVER (
                     PARTITION BY task_id ORDER BY created_at DESC, write_order DESC
                 ) AS path_rank
                 FROM (
                     SELECT *, rowid AS write_order, ROW_NUMBER() OVER (
                         PARTITION BY task_id, path ORDER BY created_at DESC, rowid DESC
                     ) AS version_rank
                     FROM artifact_versions
                     WHERE task_id IN (SELECT value FROM json_each(?1))
                       AND (
                         ?3 = 0
                         OR (SELECT selected FROM selections WHERE run_id = task_id) IS NULL
                         OR path IN (SELECT value FROM json_each(
                           (SELECT selected FROM selections WHERE run_id = task_id)))
                       )
                 )
                 WHERE version_rank = 1
             )
             WHERE path_rank <= ?2
             ORDER BY task_id, path_rank",
    )?;
    let rows = stmt.query_map(
        rusqlite::params![
            run_ids,
            RUN_ARTIFACT_PATH_LIMIT as i64,
            files == RunFiles::Chips
        ],
        row_to_record,
    )?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|error| Box::new(error) as Box<dyn std::error::Error + Send + Sync>)
}

/// Delete a session's version rows for one artifact path. Run-finish
/// sweep for files that vanished after being recorded (the model deleting
/// a bad versioned copy mid-run): a transcript chip must never point at a
/// missing file. Returns the number of rows removed.
pub fn delete_versions_for_path(
    session_id: &str,
    path: &str,
) -> Result<usize, Box<dyn std::error::Error + Send + Sync>> {
    with_db(|conn| {
        let deleted = conn.execute(
            "DELETE FROM artifact_versions WHERE session_id = ? AND path = ?",
            rusqlite::params![session_id, path],
        )?;
        Ok(deleted)
    })
}

/// First `_vNN` sibling of `path` that does not exist on disk yet — the
/// default output for tools that must never overwrite the file they read
/// (save_docx, save_pptx, save_pdf, spreadsheet_model_export). Twin of
/// `next_available_versioned_path` in glasswork_stdlib.py; the convention
/// (original counts as v1, first copy is `_v02`) must stay in lockstep.
pub fn next_available_versioned_path(path: &Path) -> PathBuf {
    let mut candidate = versioned_path(path);
    while candidate.exists() {
        candidate = versioned_path(&candidate);
    }
    candidate
}

/// Host policy for edits that promise an immutable source. The output
/// resolves as the sandbox resolves it, to the file the write lands on once
/// missing parents exist, so `link/missing/../../source` is the source.
pub fn refuse_source_overwrite(source: &Path, output: &Path) -> Result<(), String> {
    let source = std::fs::canonicalize(source)
        .map_err(|error| format!("Could not resolve artifact source: {error}"))?;
    let destination = crate::security::sandbox::normalize(output);
    if source == destination {
        return Err("Refusing to overwrite the source artifact through an equivalent path; choose a new version or omit outputPath".into());
    }
    Ok(())
}

/// Commit a new version without overwriting a concurrent writer's output.
/// The returned path is authoritative; a candidate name is never a reservation.
/// For forks a human asked for; agent tools use `write_next_version_with`.
pub fn write_next_version(source: &Path, bytes: &[u8]) -> Result<PathBuf, String> {
    write_next_version_with(
        source,
        |staging| std::fs::write(staging, bytes).map_err(|error| error.to_string()),
        |_| Ok(()),
    )
    .map(|(path, ())| path)
}

/// Explicit replacement or a new artifact whose name must never clobber
/// another writer. NewVersion starts with the candidate supplied by the caller.
#[derive(Clone, Copy)]
pub enum ArtifactPublication {
    Replace,
    NewVersion,
}

/// The next free `_vNN` sibling of `source`, with the source's mode.
/// `validate` judges every name the allocator selects, including each one
/// after a collision; agent tools pass their run's `PublicationRefusalCheck`.
pub fn write_next_version_with<T>(
    source: &Path,
    writer: impl FnOnce(&Path) -> Result<T, String>,
    validate: impl FnMut(&Path) -> Result<(), String>,
) -> Result<(PathBuf, T), String> {
    publish_artifact_with_validation(
        &next_available_versioned_path(source),
        ArtifactPublication::NewVersion,
        Some(source),
        writer,
        validate,
    )
}

/// Shared publication for byte-based and streaming document writers. Render
/// once into owned staging, then publish complete bytes. Receipts and ledger
/// records must use the returned final path, never the staging/candidate name.
/// Checks no candidate: for destinations a human chose or the host owns.
pub fn publish_artifact_with<T>(
    destination: &Path,
    mode: ArtifactPublication,
    writer: impl FnOnce(&Path) -> Result<T, String>,
) -> Result<(PathBuf, T), String> {
    publish_artifact_with_validation(destination, mode, None, writer, |_| Ok(()))
}

/// Validate the actual publication candidate, including every new name
/// selected after a concurrent-writer collision, before any file is committed.
/// `mode_source` is the file a version copies: the output takes its mode, so
/// a private (0600) source never gains a world-readable version. Without
/// one, an existing destination's mode is kept and a new file is ordinary.
/// Either way the owner keeps write permission, so a read-only (0444) file
/// still saves.
pub fn publish_artifact_with_validation<T>(
    destination: &Path,
    mode: ArtifactPublication,
    mode_source: Option<&Path>,
    writer: impl FnOnce(&Path) -> Result<T, String>,
    mut validate: impl FnMut(&Path) -> Result<(), String>,
) -> Result<(PathBuf, T), String> {
    let mut staging = crate::utils::atomic_file::create_sibling_temp(
        destination,
        mode_source.unwrap_or(destination),
    )
    .map_err(|error| format!("Could not stage artifact: {error}"))?
    .into_temp_path();
    let value = writer(&staging)?;
    std::fs::OpenOptions::new()
        .write(true)
        .open(&staging)
        .and_then(|file| file.sync_all())
        .map_err(|error| format!("Could not sync artifact: {error}"))?;
    let mut candidate = if destination.is_absolute() {
        destination.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| error.to_string())?
            .join(destination)
    };
    if matches!(mode, ArtifactPublication::Replace) {
        validate(&candidate)?;
        crate::utils::commit_sibling_temp_file(&staging, &candidate)
            .map_err(|error| format!("Could not place artifact: {error}"))?;
        return Ok((candidate, value));
    }
    loop {
        // Match the replacement publisher's isolated crash rendezvous. Keep
        // validation after the pause so a changed source still refuses.
        #[cfg(feature = "eval-runner")]
        crate::desktop_eval::checkpoint(
            "file_staged",
            &candidate,
            serde_json::json!({"stagedPath":staging.to_path_buf()}),
        );
        validate(&candidate)?;
        match staging.persist_noclobber(&candidate) {
            Ok(()) => {
                #[cfg(feature = "eval-runner")]
                crate::desktop_eval::checkpoint(
                    "file_published",
                    &candidate,
                    serde_json::json!({"publication":"new_version"}),
                );
                return Ok((candidate, value));
            }
            Err(error) => {
                staging = error.path;
                if error.error.kind() == std::io::ErrorKind::AlreadyExists {
                    candidate = versioned_path(&candidate);
                } else {
                    return Err(format!(
                        "Could not save artifact version '{}': {}",
                        candidate.display(),
                        error.error
                    ));
                }
            }
        }
    }
}

/// The next `_vNN` name in GlassWork's artifact convention, ignoring disk:
/// `model.xlsx` → `model_v02.xlsx`, `model_v02.xlsx` → `model_v03.xlsx`.
fn versioned_path(path: &Path) -> PathBuf {
    let stem = path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("document");
    let suffix = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("");
    let regex = Regex::new(r"^(.*?)_v(\d+)$").expect("valid version regex");
    let (base, next) = regex
        .captures(stem)
        .and_then(|captures| {
            Some((
                captures.get(1)?.as_str().to_string(),
                captures
                    .get(2)?
                    .as_str()
                    .parse::<usize>()
                    .ok()?
                    .checked_add(1)?,
            ))
        })
        .unwrap_or_else(|| (stem.to_string(), 2));
    let token = if next < 100 {
        format!("v{next:02}")
    } else {
        format!("v{next}")
    };
    let file_name = if suffix.is_empty() {
        format!("{base}_{token}")
    } else {
        format!("{base}_{token}.{suffix}")
    };
    path.with_file_name(file_name)
}

/// Version-family identity for the `_vNN` convention: two paths belong to
/// the same artifact family when parent dir, stem-minus-`_vNN` suffix, and
/// extension all match (case-insensitive stem/extension). This is the
/// identity primitive behind active-version affinity — resolution asks
/// "which live model owns this family", never "which file has these bytes".
///
/// Kept beside `versioned_path` so the whole `_vNN` convention has one
/// home. Note one deliberate divergence: `versioned_path` matches the
/// version suffix case-sensitively (`Report_V2.docx` versions to
/// `Report_V2_v02.docx`, preserving the author's name), while family
/// identity is case-insensitive (`Report_V2` and `report_v2` are the same
/// family) — do not "unify" these without changing pinned output names.
///
/// Returns `(parent_dir, family_stem_lowercase, extension_lowercase)`;
/// `None` when the path has no stem or extension.
pub fn version_family_key(path: &str) -> Option<(String, String, String)> {
    let path = Path::new(path.trim());
    let stem = path.file_stem()?.to_str()?;
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    let lower_stem = stem.to_ascii_lowercase();
    let family_stem = lower_stem
        .rfind("_v")
        .filter(|index| {
            let suffix = &lower_stem[index + 2..];
            !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit())
        })
        .map(|index| lower_stem[..index].to_string())
        .unwrap_or(lower_stem);
    let parent = path
        .parent()
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_default();
    Some((parent, family_stem, extension))
}

pub fn is_versioned_artifact_path(path: &Path) -> bool {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| value.to_ascii_lowercase())
        .unwrap_or_default();
    crate::image_preview::is_image_extension(&extension)
        || matches!(
            Some(extension.as_str()),
            Some(
                "docx"
                    | "doc"
                    | "docm"
                    | "xlsx"
                    | "xls"
                    | "xlsm"
                    | "xlsb"
                    | "pptx"
                    | "ppt"
                    | "pptm"
                    | "potx"
                    | "pdf"
                    | "mp3"
                    | "m4a"
                    | "wav"
                    | "aiff"
                    | "aif",
            )
        )
}

fn latest_matching_hash(
    conn: &rusqlite::Connection,
    path: &str,
    session_id: Option<&str>,
    task_id: Option<&str>,
    content_hash: Option<&str>,
) -> Result<Option<ArtifactVersionRecord>, Box<dyn std::error::Error + Send + Sync>> {
    let Some(content_hash) = content_hash else {
        return Ok(None);
    };
    // The path's latest row in ANY scope: a scoped lookup would find this
    // run's older row under another run's newer write and hide the restore.
    let mut stmt = conn.prepare(
        "SELECT id, project_id, session_id, task_id, surface, artifact_type, version_type,
                title, path, source_path, version_number, file_size, content_hash,
                preview_text, thumbnail_path, metadata_json, created_at
         FROM artifact_versions
         WHERE path = ?
         ORDER BY created_at DESC, rowid DESC
         LIMIT 1",
    )?;
    let mut rows = stmt.query(rusqlite::params![path])?;
    if let Some(row) = rows.next()? {
        let latest = row_to_record(row)?;
        // Deduplicate a repeated observation, not a different run or a
        // later restoration of bytes that appeared before another write.
        let repeated = latest.content_hash.as_deref() == Some(content_hash)
            && latest.session_id.as_deref() == session_id
            && latest.task_id.as_deref() == task_id;
        Ok(repeated.then_some(latest))
    } else {
        Ok(None)
    }
}

fn row_to_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<ArtifactVersionRecord> {
    Ok(ArtifactVersionRecord {
        id: row.get(0)?,
        project_id: row.get(1)?,
        session_id: row.get(2)?,
        task_id: row.get(3)?,
        surface: row.get(4)?,
        artifact_type: row.get(5)?,
        version_type: row.get(6)?,
        title: row.get(7)?,
        path: row.get(8)?,
        source_path: row.get(9)?,
        version_number: row.get(10)?,
        file_size: row.get(11)?,
        content_hash: row.get(12)?,
        preview_text: row.get(13)?,
        thumbnail_path: row.get(14)?,
        metadata_json: row.get(15)?,
        created_at: row.get(16)?,
    })
}

fn artifact_type_for_path(path: &Path) -> String {
    path.extension()
        .and_then(|value| value.to_str())
        .map(|value| value.to_ascii_lowercase())
        .unwrap_or_else(|| "file".to_string())
}

fn version_number_for_path(path: &Path) -> Option<i64> {
    let stem = path.file_stem()?.to_str()?;
    let re = Regex::new(r"_v(\d+)$").ok()?;
    re.captures(stem)
        .and_then(|captures| captures.get(1))
        .and_then(|value| value.as_str().parse::<i64>().ok())
        .or(Some(1))
}

fn empty_to_default(value: String, fallback: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}

fn normalize_surface(value: String) -> String {
    match value.trim() {
        // Compatibility-only for artifacts recorded before these modes were
        // folded into Workroom.
        "" | "grounded_research" | "knowledge" | "knowledge_lm" | "local_coding" | "cody" => {
            "workroom".to_string()
        }
        other => other.to_string(),
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn preview_for_bytes(path: &Path, artifact_type: &str, bytes: &[u8]) -> Result<String, String> {
    match artifact_type {
        "docx" => preview_docx(bytes),
        "pptx" => preview_pptx(bytes),
        "xlsx" | "xlsm" | "xls" | "xlsb" => preview_spreadsheet(bytes),
        "txt" | "md" | "markdown" | "csv" | "tsv" | "json" => std::str::from_utf8(bytes)
            .map(|text| truncate_preview(text, 3000))
            .map_err(|error| error.to_string()),
        _ => Ok(format!(
            "{} file saved at {}",
            artifact_type.to_uppercase(),
            path.display()
        )),
    }
}

fn preview_docx(bytes: &[u8]) -> Result<String, String> {
    let file = std::io::Cursor::new(bytes);
    let mut archive = zip::ZipArchive::new(file).map_err(|error| error.to_string())?;
    let document = crate::ooxml::zip_text(&mut archive, "word/document.xml")?;
    Ok(truncate_preview(&xml_to_text(&document), 3000))
}

fn preview_pptx(bytes: &[u8]) -> Result<String, String> {
    let file = std::io::Cursor::new(bytes);
    let mut archive = zip::ZipArchive::new(file).map_err(|error| error.to_string())?;
    let mut slide_names: Vec<String> = crate::ooxml::zip_names(&mut archive)?
        .into_iter()
        .filter(|name| name.starts_with("ppt/slides/slide") && name.ends_with(".xml"))
        .collect();
    slide_names.sort_by_key(|name| {
        name.trim_start_matches("ppt/slides/slide")
            .trim_end_matches(".xml")
            .parse::<u32>()
            .unwrap_or(u32::MAX)
    });
    let mut lines = Vec::new();
    for (index, name) in slide_names.iter().take(20).enumerate() {
        let xml = crate::ooxml::zip_text(&mut archive, name)?;
        let text = xml_to_text(&xml);
        if !text.trim().is_empty() {
            lines.push(format!("Slide {}: {}", index + 1, text));
        }
    }
    Ok(truncate_preview(&lines.join("\n"), 3000))
}

fn preview_spreadsheet(bytes: &[u8]) -> Result<String, String> {
    let workbook = crate::spreadsheet::open_calamine_bytes(bytes)?;
    let sheets = workbook.sheet_names().to_vec();
    if sheets.is_empty() {
        return Ok("Spreadsheet with no visible sheets.".to_string());
    }
    Ok(truncate_preview(
        &format!("Sheets: {}", sheets.join(", ")),
        3000,
    ))
}

fn xml_to_text(xml: &str) -> String {
    // Previews flatten lines; character semantics stay shared with document
    // reads and artifact verification so the displayed punctuation cannot drift.
    crate::document_extract::office_xml_to_text(xml)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn truncate_preview(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        value.to_string()
    } else {
        let mut out = value
            .chars()
            .take(max_chars.saturating_sub(3))
            .collect::<String>();
        out.push_str("...");
        out
    }
}

/// Test support: the agent's `artifact_outputs` call as the ledger sink
/// records it, which is what makes an empty selection the agent's choice.
#[cfg(test)]
pub(crate) fn record_output_tool_call(
    thread: &str,
    run: &str,
    paths: serde_json::Value,
    status: &str,
) {
    use crate::conversation::store::{self, AppendRunEventInput, RecordToolCallInput};
    let event = store::append_run_event(AppendRunEventInput {
        id: None,
        run_id: run.into(),
        thread_id: thread.into(),
        sequence: None,
        event_type: "tool_call".into(),
        summary: "artifact_outputs".into(),
        detail: serde_json::json!({}),
        group_id: None,
        parent_event_id: None,
        started_at: None,
        finished_at: None,
        status: Some(status.into()),
    })
    .unwrap();
    store::record_tool_call(RecordToolCallInput {
        id: None,
        run_id: run.into(),
        event_id: event.id,
        tool_name: "artifact_outputs".into(),
        status: status.into(),
        input_summary: None,
        input_json: Some(serde_json::json!({ "paths": paths })),
        output_summary: None,
        output_json: None,
        started_at: None,
        finished_at: None,
    })
    .unwrap();
}

#[cfg(test)]
mod tests {
    /// The write creates `missing/` under the link's target, so both `..`
    /// pop real directories and the output is the source itself.
    #[cfg(unix)]
    #[test]
    fn source_overwrite_through_a_link_and_missing_folder_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir_all(real.join("child")).unwrap();
        let source = real.join("source.docx");
        std::fs::write(&source, b"source").unwrap();
        let alias = dir.path().join("child-alias");
        std::os::unix::fs::symlink(real.join("child"), &alias).unwrap();
        let output = alias.join("missing/../../source.docx");
        assert!(super::refuse_source_overwrite(&source, &output).is_err());
        assert!(super::refuse_source_overwrite(&source, &alias.join("../other.docx")).is_ok());
    }

    #[test]
    fn identical_files_keep_each_runs_provenance() {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.txt");
        std::fs::write(&path, b"same saved result").unwrap();
        let record = |task: Option<&str>, session: Option<&str>| {
            record_file_version(RecordArtifactVersionInput {
                project_id: None,
                session_id: session.map(str::to_owned),
                task_id: task.map(str::to_owned),
                surface: "workroom".into(),
                artifact_type: None,
                version_type: "auto".into(),
                title: None,
                path: path.to_string_lossy().into_owned(),
                source_path: None,
                thumbnail_path: None,
                metadata: serde_json::json!({}),
            })
            .unwrap()
        };
        let first = record(Some("run-first"), Some("session"));
        assert_eq!(record(Some("run-first"), Some("session")).id, first.id);
        let second = record(Some("run-second"), Some("session"));
        assert_ne!(second.id, first.id, "same bytes do not mean the same run");
        assert_eq!(second.task_id.as_deref(), Some("run-second"));
        let unscoped = record(None, None);
        assert_ne!(
            unscoped.id, first.id,
            "missing scope must not match a scoped record"
        );
        assert_eq!(record(None, None).id, unscoped.id);
        let runs = list_versions(ArtifactVersionFilter {
            session_id: Some("session".into()),
            task_id: Some("run-second".into()),
            ..Default::default()
        })
        .unwrap();
        assert!(runs.iter().any(|version| version.id == second.id));
    }

    /// Dedupe must compare against the path's latest row in ANY scope: a run
    /// restoring its earlier bytes over another run's write is a new version,
    /// or the newest listed version would name bytes no longer on disk.
    #[test]
    fn restoring_bytes_over_another_runs_write_is_a_new_version() {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p.xlsx");
        let record = |session: &str, task: &str| {
            record_file_version(RecordArtifactVersionInput {
                project_id: None,
                session_id: Some(session.into()),
                task_id: Some(task.into()),
                surface: "workroom".into(),
                artifact_type: None,
                version_type: "auto".into(),
                title: None,
                path: path.to_string_lossy().into_owned(),
                source_path: None,
                thumbnail_path: None,
                metadata: serde_json::json!({}),
            })
            .unwrap()
        };
        std::fs::write(&path, b"X").unwrap();
        let b1 = record("S1", "B");
        std::fs::write(&path, b"Y").unwrap();
        record("S2", "C");
        std::fs::write(&path, b"X").unwrap();
        let b2 = record("S1", "B");
        assert_ne!(b2.id, b1.id, "run B's restore must not reuse its stale row");
        let listed = list_versions(ArtifactVersionFilter {
            path: Some(path.to_string_lossy().into_owned()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(listed[0].id, b2.id);
        assert_eq!(
            listed[0].content_hash.as_deref(),
            Some(sha256_hex(b"X").as_str())
        );
        let captured = std::fs::read(&path).unwrap();
        std::fs::write(&path, b"a different file").unwrap();
        let snapshot = record_captured_version(
            RecordArtifactVersionInput {
                project_id: None,
                session_id: None,
                task_id: None,
                surface: "workroom".into(),
                artifact_type: Some("txt".into()),
                version_type: "auto".into(),
                title: None,
                path: path.display().to_string(),
                source_path: None,
                thumbnail_path: None,
                metadata: serde_json::json!({}),
            },
            path.clone(),
            &captured,
        )
        .unwrap();
        assert_eq!(snapshot.file_size, Some(1));
        assert_eq!(snapshot.content_hash, Some(sha256_hex(b"X")));
        assert_eq!(snapshot.preview_text.as_deref(), Some("X"));
    }

    /// A run that saved memo.docx once and then re-exported model.xlsx a
    /// dozen times saved TWO files. Limiting checkpoint rows before the
    /// per-path pass let the re-exports push the memo out of the chip row.
    #[test]
    fn run_file_limit_counts_paths_not_checkpoints() {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        let record = |run: &str, name: &str, bytes: String| {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            record_file_version(RecordArtifactVersionInput {
                project_id: None,
                session_id: Some("thread-paths".into()),
                task_id: Some(run.into()),
                surface: "workroom".into(),
                artifact_type: None,
                version_type: "auto".into(),
                title: None,
                path: path.to_string_lossy().into_owned(),
                source_path: None,
                thumbnail_path: None,
                metadata: serde_json::json!({}),
            })
            .unwrap()
        };
        let memo = record("run-paths", "memo.docx", "memo".into());
        let mut model = None;
        for export in 0..RUN_ARTIFACT_PATH_LIMIT {
            model = Some(record(
                "run-paths",
                "model.xlsx",
                format!("export {export}"),
            ));
        }
        let other_run = record("run-other", "other.docx", "other".into());

        let latest = latest_versions_for_runs(&["run-paths".into()], RunFiles::Saved).unwrap();

        let ids = latest
            .iter()
            .map(|record| record.id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            ids,
            vec![model.unwrap().id.as_str(), memo.id.as_str()],
            "one newest version per saved file, newest first"
        );
        assert!(!ids.contains(&other_run.id.as_str()));

        // The limit counts files, newest first.
        for file in 0..=RUN_ARTIFACT_PATH_LIMIT {
            record("run-many", &format!("file-{file}.docx"), format!("{file}"));
        }
        let many = latest_versions_for_runs(&["run-many".into()], RunFiles::Saved).unwrap();
        assert_eq!(many.len(), RUN_ARTIFACT_PATH_LIMIT);
        assert!(many[0]
            .path
            .ends_with(&format!("file-{RUN_ARTIFACT_PATH_LIMIT}.docx")));
        assert!(!many
            .iter()
            .any(|record| record.path.ends_with("file-0.docx")));
    }

    fn output_test_run() -> (String, String) {
        use crate::conversation::store::{
            self, AppendMessageInput, EnsureThreadInput, StartRunInput,
        };
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let thread_id = format!("outputs-test-{}", uuid::Uuid::new_v4());
        store::ensure_thread(EnsureThreadInput {
            id: thread_id.clone(),
            project_id: None,
            title: None,
            mode: Some("work".into()),
        })
        .unwrap();
        let message = store::append_message(AppendMessageInput {
            id: None,
            thread_id: thread_id.clone(),
            project_id: None,
            parent_message_id: None,
            use_active_leaf_parent: false,
            role: "user".into(),
            mode: "work".into(),
            content: "Create a flyer".into(),
            content_format: None,
            status: None,
            source: "test".into(),
            created_at: None,
            run_id: None,
            retry_of_message_id: None,
            metadata: serde_json::json!({}),
        })
        .unwrap();
        let run = store::start_run(StartRunInput {
            id: None,
            thread_id: thread_id.clone(),
            project_id: None,
            user_message_id: message.id,
            mode: "work".into(),
            provider: None,
            model: None,
            retry_of_run_id: None,
            metadata: serde_json::json!({ "preserved": true }),
        })
        .unwrap();
        (thread_id, run.id)
    }

    fn record_test_output(run_id: &str, path: &Path) -> ArtifactVersionRecord {
        std::fs::write(path, b"output").unwrap();
        record_file_version(RecordArtifactVersionInput {
            project_id: None,
            session_id: None,
            task_id: Some(run_id.into()),
            surface: "workroom".into(),
            artifact_type: None,
            version_type: "auto".into(),
            title: None,
            path: path.to_string_lossy().into_owned(),
            source_path: None,
            thumbnail_path: None,
            metadata: serde_json::json!({}),
        })
        .unwrap()
    }

    fn run_output_events(run: &str) -> Vec<(String, String)> {
        with_db(|conn| {
            let mut stmt = conn.prepare(
                "SELECT event_type, actor FROM conversation_ledger_events
                 WHERE run_id = ?1 AND event_type LIKE 'run.artifact_outputs_%'
                 ORDER BY sequence",
            )?;
            let rows = stmt.query_map([run], |row| Ok((row.get(0)?, row.get(1)?)))?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .unwrap()
    }

    #[test]
    fn output_selection_narrows_chips_only_and_a_host_clear_restores_the_fallback() {
        use crate::conversation::{projection, store};
        let (thread, run) = output_test_run();
        let (_, legacy_run) = output_test_run();
        let dir = tempfile::tempdir().unwrap();
        let final_path = dir.path().join("flyer.pdf");
        let probe_path = dir.path().join("test.pdf");
        let final_record = record_test_output(&run, &final_path);
        record_test_output(&run, &probe_path);
        let legacy = record_test_output(&legacy_run, &dir.path().join("legacy.pdf"));
        let this_run = std::slice::from_ref(&run);
        let chips = |runs: &[String]| latest_versions_for_runs(runs, RunFiles::Chips).unwrap();
        let saved = |runs: &[String]| latest_versions_for_runs(runs, RunFiles::Saved).unwrap();
        let rebuild = || {
            with_db(|conn| projection::rebuild_thread_projection_conn(conn, &thread).map(|_| ()))
                .unwrap()
        };
        assert_eq!(
            chips(this_run).len(),
            2,
            "no selection shows every saved file"
        );

        // Canonical aliases deduplicate and persist the exact recorded path.
        assert_eq!(
            select_run_outputs(
                &run,
                &[final_path.clone(), dir.path().join(".").join("flyer.pdf")]
            )
            .unwrap(),
            vec![final_path.clone()]
        );
        let run_record = store::get_run(&run).unwrap().unwrap();
        assert_eq!(run_record.metadata["preserved"], true);
        assert_eq!(
            run_record.metadata["finalArtifactPaths"],
            serde_json::json!([final_record.path])
        );
        rebuild();
        let outputs = chips(&[run.clone(), legacy_run]);
        assert_eq!(outputs.len(), 2);
        assert!(outputs.iter().any(|output| output.id == final_record.id));
        assert!(outputs.iter().any(|output| output.id == legacy.id));
        assert_eq!(
            saved(this_run).len(),
            2,
            "continuation and Workbench promotion still see the probe"
        );

        // A host clear restores the fallback, survives replay, and the
        // ledger names the System, not the agent, as its actor.
        clear_run_outputs(&run).unwrap();
        rebuild();
        let run_record = store::get_run(&run).unwrap().unwrap();
        assert!(run_record.metadata.get("finalArtifactPaths").is_none());
        assert_eq!(run_record.metadata["preserved"], true);
        assert_eq!(chips(this_run).len(), 2);
        assert_eq!(
            run_output_events(&run),
            vec![
                ("run.artifact_outputs_selected".into(), "agent".into()),
                ("run.artifact_outputs_cleared".into(), "system".into()),
            ]
        );

        record_output_tool_call(&thread, &run, serde_json::json!([]), "complete");
        select_run_outputs(&run, &[]).unwrap();
        rebuild();
        assert!(
            chips(this_run).is_empty(),
            "explicit empty is not the fallback"
        );
        assert_eq!(
            saved(this_run).len(),
            2,
            "an explicit empty selection never hides saved files from the next run"
        );
    }

    /// 1.1.12 and 1.1.13 seeded `[]` from the host (recorded as the Agent)
    /// at run start and end. Without an empty `artifact_outputs` call in the
    /// run, that `[]` is the seed, not a choice, and must not hide the chips.
    #[test]
    fn a_host_seeded_empty_selection_does_not_hide_chips() {
        let (thread, run) = output_test_run();
        let dir = tempfile::tempdir().unwrap();
        record_test_output(&run, &dir.path().join("flyer.pdf"));
        let this_run = std::slice::from_ref(&run);
        let chips = || latest_versions_for_runs(this_run, RunFiles::Chips).unwrap();

        // The legacy host seed: `[]` with no agent call behind it.
        select_run_outputs(&run, &[]).unwrap();
        assert_eq!(
            chips().len(),
            1,
            "a seed without an agent call is no selection"
        );

        // A failed or non-empty agent call does not make the seed a choice.
        record_output_tool_call(&thread, &run, serde_json::json!([]), "failed");
        record_output_tool_call(&thread, &run, serde_json::json!(["flyer.pdf"]), "complete");
        assert_eq!(chips().len(), 1);

        // The agent's own empty selection hides the chips.
        record_output_tool_call(&thread, &run, serde_json::json!([]), "complete");
        assert!(chips().is_empty(), "the agent chose no file deliverables");

        // A later file selection supersedes it; the legacy end-of-run seed
        // `[]` over that choice is no selection. A failed call after it
        // changes nothing.
        record_output_tool_call(&thread, &run, serde_json::json!(["flyer.pdf"]), "complete");
        record_output_tool_call(&thread, &run, serde_json::json!([]), "failed");
        assert_eq!(chips().len(), 1, "the last call selected files");
    }

    #[test]
    fn rejected_output_selection_does_not_replace_the_previous_selection() {
        let (_, run) = output_test_run();
        let (_, other_run) = output_test_run();
        let dir = tempfile::tempdir().unwrap();
        let final_path = dir.path().join("flyer.pdf");
        let final_record = record_test_output(&run, &final_path);
        let other_path = dir.path().join("other.pdf");
        record_test_output(&other_run, &other_path);
        let unrecorded = dir.path().join("unrecorded.pdf");
        std::fs::write(&unrecorded, b"unrecorded").unwrap();
        let html_source = dir.path().join("flyer.html");
        std::fs::write(&html_source, b"<html></html>").unwrap();
        select_run_outputs(&run, std::slice::from_ref(&final_path)).unwrap();

        for invalid in [
            dir.path().join("missing.pdf"),
            other_path,
            unrecorded.clone(),
            dir.path().to_path_buf(),
            html_source.clone(),
        ] {
            assert!(select_run_outputs(&run, &[final_path.clone(), invalid]).is_err());
            let outputs =
                latest_versions_for_runs(std::slice::from_ref(&run), RunFiles::Chips).unwrap();
            assert_eq!(outputs.len(), 1);
            assert_eq!(outputs[0].id, final_record.id);
        }
        // An HTML source is refused for its type, not as an unrecorded file.
        let error = select_run_outputs(&run, &[html_source])
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("flyer.html cannot be an output chip"),
            "{error}"
        );
        assert!(error.contains("Office, PDF, image and audio"), "{error}");
        // An unrecorded path is answered with what this run did save, so the
        // next call can name it.
        let error = select_run_outputs(&run, &[unrecorded])
            .unwrap_err()
            .to_string();
        // Only these kinds are recorded, so both answers name them.
        assert!(
            error.contains("Office, PDF, image and audio files this run saved: "),
            "{error}"
        );
        assert!(error.contains(&final_record.path), "{error}");
        let (_, empty_run) = output_test_run();
        let error = select_run_outputs(&empty_run, std::slice::from_ref(&final_path))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("This run has saved no Office, PDF, image or audio file"),
            "{error}"
        );
        assert!(select_run_outputs(&run, &vec![final_path; RUN_ARTIFACT_PATH_LIMIT + 1]).is_err());
        assert!(select_run_outputs("missing-run", &[]).is_err());
    }

    #[test]
    fn same_second_checkpoints_list_latest_write_first() {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.txt");
        let mut versions = Vec::new();
        for content in ["first", "second", "first"] {
            std::fs::write(&path, content).unwrap();
            versions.push(
                record_file_version(RecordArtifactVersionInput {
                    project_id: None,
                    session_id: None,
                    task_id: None,
                    surface: "workroom".into(),
                    artifact_type: None,
                    version_type: "auto".into(),
                    title: None,
                    path: path.to_string_lossy().into_owned(),
                    source_path: None,
                    thumbnail_path: None,
                    metadata: serde_json::json!({}),
                })
                .unwrap(),
            );
        }
        with_db(|conn| {
            conn.execute(
                "UPDATE artifact_versions SET created_at = 123 WHERE path = ?1",
                [&versions[0].path],
            )?;
            Ok(())
        })
        .unwrap();
        let listed = list_versions(ArtifactVersionFilter {
            path: Some(versions[0].path.clone()),
            ..Default::default()
        })
        .unwrap();
        assert_ne!(
            versions[0].id, versions[2].id,
            "restoring earlier bytes is a new checkpoint"
        );
        assert_eq!(
            listed[0].id, versions[2].id,
            "newest means write order even within one second"
        );
    }

    #[test]
    fn publication_revalidates_collision_candidates_before_committing() {
        let dir = tempfile::tempdir().unwrap();
        let destination = dir.path().join("memo.docx");
        std::fs::write(&destination, b"existing").unwrap();
        let mut candidates = Vec::new();
        let result = super::publish_artifact_with_validation(
            &destination,
            super::ArtifactPublication::NewVersion,
            None,
            |staging| std::fs::write(staging, b"new").map_err(|error| error.to_string()),
            |candidate| {
                candidates.push(candidate.to_path_buf());
                if candidate == destination {
                    Ok(())
                } else {
                    Err("candidate refused".into())
                }
            },
        );
        assert_eq!(result.unwrap_err(), "candidate refused");
        assert_eq!(
            candidates,
            vec![destination.clone(), dir.path().join("memo_v02.docx")]
        );
        assert_eq!(std::fs::read(&destination).unwrap(), b"existing");
        assert!(!dir.path().join("memo_v02.docx").exists());
    }

    use super::*;

    /// Same phantom-space regression as the document_read extractor:
    /// formatting-run boundaries must strip to nothing (no fabricated
    /// "Appendix T hree"), while structural tags still separate text.
    #[test]
    fn preview_xml_strips_run_boundaries_without_phantom_spaces() {
        let xml = r#"<w:document><w:body><w:p><w:r><w:rPr><w:i/></w:rPr><w:t>Appendix T</w:t></w:r><w:r><w:t>hree</w:t></w:r></w:p><w:p><w:r><w:t>Findings &amp; next steps.</w:t></w:r></w:p></w:body></w:document>"#;

        assert_eq!(xml_to_text(xml), "Appendix Three Findings & next steps.");
    }

    /// Same character-element regression as the document_read extractor:
    /// `<w:noBreakHyphen/>` reads back as a hyphen, `<w:sym/>` leaves a
    /// space placeholder, and text-box content stays apart from its
    /// anchor text instead of fusing onto it.
    #[test]
    fn preview_xml_keeps_character_elements_and_text_boxes_apart() {
        let xml = r#"<w:document><w:body><w:p><w:r><w:t>call 555</w:t></w:r><w:r><w:noBreakHyphen/></w:r><w:r><w:t>1234</w:t></w:r></w:p><w:p><w:r><w:t>Item</w:t></w:r><w:r><w:sym w:font="Wingdings" w:char="F0E0"/></w:r><w:r><w:t>next</w:t></w:r></w:p><w:p><w:r><w:t>Anchor text</w:t></w:r><w:r><w:drawing><wp:anchor><a:graphic><a:graphicData><wps:wsp><wps:txbx><w:txbxContent><w:p><w:r><w:t>Box text</w:t></w:r></w:p></w:txbxContent></wps:txbx></wps:wsp></a:graphicData></a:graphic></wp:anchor></w:drawing></w:r></w:p></w:body></w:document>"#;

        let text = xml_to_text(xml);

        assert!(
            text.contains("call 555\u{2011}1234"),
            "no-break hyphen must read back as a hyphen: {text}"
        );
        assert!(
            text.contains("Item next"),
            "w:sym must leave a placeholder space: {text}"
        );
        assert!(
            text.contains("Anchor text Box text"),
            "text-box content must not fuse onto anchor text: {text}"
        );
    }

    /// The `_vNN` ordinal table. Mirrored case-for-case by
    /// `artifactVersionOrdinal` in `apps/desktop/src/lib/workbench.ts`, whose
    /// test asserts the same rows — the two sides disagreed on `Report_V2`
    /// (capital V) because the frontend copies carried an `/i` flag this
    /// regex has never had, and Rust is the side that allocates the next name.
    #[test]
    fn version_number_defaults_original_to_one() {
        assert_eq!(version_number_for_path(Path::new("deck.pptx")), Some(1));
        assert_eq!(version_number_for_path(Path::new("deck_v02.pptx")), Some(2));
        assert_eq!(
            version_number_for_path(Path::new("deck_v100.pptx")),
            Some(100)
        );
        // Case-sensitive: an upper-case V is not the convention's suffix, so
        // the file is an ORIGINAL named with a V, not version 2.
        assert_eq!(
            version_number_for_path(Path::new("Report_V2.docx")),
            Some(1)
        );
        assert_eq!(
            version_number_for_path(Path::new("Report_v2.docx")),
            Some(2)
        );
    }

    /// Every deck format GlassSlides saves gets a version row; `.potx`
    /// saves used to leave none.
    #[test]
    fn every_saved_deck_format_is_a_versioned_artifact() {
        for name in ["deck.pptx", "deck.pptm", "deck.potx", "DECK.POTX"] {
            assert!(is_versioned_artifact_path(Path::new(name)), "{name}");
        }
        assert!(!is_versioned_artifact_path(Path::new("notes.txt")));
    }

    #[test]
    fn versioned_path_follows_the_artifact_convention() {
        // Original counts as v1, so the first copy is _v02 — the same
        // convention glasswork_stdlib.py pins for the python tool.
        assert_eq!(
            versioned_path(Path::new("/tmp/model.xlsx")),
            PathBuf::from("/tmp/model_v02.xlsx")
        );
        assert_eq!(
            versioned_path(Path::new("model_v02.xlsm")),
            PathBuf::from("model_v03.xlsm")
        );
        assert_eq!(
            versioned_path(Path::new("doc_v99.pptx")),
            PathBuf::from("doc_v100.pptx")
        );
    }

    #[test]
    fn next_available_versioned_path_skips_names_taken_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("model.xlsx");
        std::fs::write(&source, b"v1").unwrap();
        assert_eq!(
            next_available_versioned_path(&source),
            dir.path().join("model_v02.xlsx")
        );
        std::fs::write(dir.path().join("model_v02.xlsx"), b"v2").unwrap();
        assert_eq!(
            next_available_versioned_path(&source),
            dir.path().join("model_v03.xlsx")
        );
    }

    #[test]
    fn release_safety_publication_keeps_a_file_created_during_render() {
        let dir = tempfile::tempdir().unwrap();
        let candidate = dir.path().join("report_v02.xlsx");
        let (output, ()) =
            publish_artifact_with(&candidate, ArtifactPublication::NewVersion, |staging| {
                std::fs::write(staging, b"this export").unwrap();
                // Deterministically race allocation: another writer wins while
                // our complete file is still private staging.
                std::fs::write(&candidate, b"other export").unwrap();
                Ok(())
            })
            .unwrap();
        assert_eq!(output, dir.path().join("report_v03.xlsx"));
        assert_eq!(std::fs::read(candidate).unwrap(), b"other export");
        assert_eq!(std::fs::read(output).unwrap(), b"this export");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn release_safety_concurrent_versions_keep_every_completed_output() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("report.docx");
        std::fs::write(&source, b"source stays unchanged").unwrap();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let writers: Vec<_> = (0..8)
            .map(|index| {
                let source = source.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    let bytes = vec![index as u8; 128 * 1024];
                    barrier.wait();
                    let path = write_next_version(&source, &bytes).unwrap();
                    (path, bytes)
                })
            })
            .collect();
        let outputs: Vec<_> = writers
            .into_iter()
            .map(|writer| writer.join().unwrap())
            .collect();
        let unique: std::collections::HashSet<_> = outputs.iter().map(|(path, _)| path).collect();
        assert_eq!(unique.len(), 8);
        for (path, bytes) in outputs {
            assert_eq!(std::fs::read(path).unwrap(), bytes);
        }
        assert_eq!(std::fs::read(source).unwrap(), b"source stays unchanged");
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            9,
            "no temporary files left"
        );
    }

    #[cfg(unix)]
    #[test]
    fn release_safety_version_write_never_follows_an_existing_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("report.docx");
        let target = dir.path().join("missing-target.docx");
        std::os::unix::fs::symlink(&target, dir.path().join("report_v02.docx")).unwrap();
        let output = write_next_version(&source, b"complete").unwrap();
        assert_eq!(output, dir.path().join("report_v03.docx"));
        assert!(!target.exists());
    }

    /// A version is a copy of its source, so a private (0600) document's
    /// `_vNN` stays private, while an ordinary source keeps an ordinary
    /// version. The version is a NEW file, so nothing exists at the candidate
    /// to copy a mode from: it must come from the source.
    #[cfg(unix)]
    #[test]
    fn a_new_version_takes_its_source_mode() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let dir = tempfile::tempdir().unwrap();
        let private = dir.path().join("private.pdf");
        std::fs::write(&private, b"v1").unwrap();
        std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o600)).unwrap();
        let version = write_next_version(&private, b"v2").unwrap();
        assert_eq!(version, dir.path().join("private_v02.pdf"));
        assert_eq!(mode(&version), 0o600, "{:o}", mode(&version));

        let ordinary = dir.path().join("ordinary.pdf");
        std::fs::write(&ordinary, b"v1").unwrap();
        let version = write_next_version(&ordinary, b"v2").unwrap();
        assert_eq!(mode(&version), mode(&ordinary));
    }

    /// Protecting an original and saving a `_vNN` must work: writers reopen
    /// the staging file by path, so a version of a read-only (0444 or 0400)
    /// source stays owner-writable and keeps the source's other bits. A
    /// working-version fork is also saved in place later.
    #[cfg(unix)]
    #[test]
    fn a_read_only_source_gets_an_owner_writable_version() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let dir = tempfile::tempdir().unwrap();
        for (name, source_mode, version_mode) in [
            ("readonly.pdf", 0o444, 0o644),
            ("private.pdf", 0o400, 0o600),
        ] {
            let source = dir.path().join(name);
            std::fs::write(&source, b"v1").unwrap();
            std::fs::set_permissions(&source, std::fs::Permissions::from_mode(source_mode))
                .unwrap();
            let version = write_next_version(&source, b"v2")
                .unwrap_or_else(|error| panic!("{name}: {error}"));
            assert_eq!(std::fs::read(&version).unwrap(), b"v2");
            assert_eq!(mode(&version), version_mode, "{name}: {:o}", mode(&version));
            assert_eq!(
                mode(&source),
                source_mode,
                "{name}: the source is untouched"
            );
        }
    }

    #[test]
    fn office_artifact_detection_covers_expected_formats() {
        assert!(is_versioned_artifact_path(Path::new("report.docx")));
        assert!(is_versioned_artifact_path(Path::new("model.xlsx")));
        assert!(is_versioned_artifact_path(Path::new("deck.pptx")));
        assert!(is_versioned_artifact_path(Path::new("report.pdf")));
        assert!(is_versioned_artifact_path(Path::new("briefing.mp3")));
        assert!(is_versioned_artifact_path(Path::new("briefing.aiff")));
        for extension in crate::image_preview::IMAGE_EXTENSIONS {
            assert!(is_versioned_artifact_path(Path::new(&format!(
                "flyer.{extension}"
            ))));
        }
        assert!(!is_versioned_artifact_path(Path::new("notes.md")));
    }
}
