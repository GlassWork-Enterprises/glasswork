mod sessions;

use crate::glass_slides::{
    slide_face_css, SlideFaceEmbedding, SlideRender, SlidesAnchor, SlidesAssertionResult,
    SlidesDescriptor, SlidesDocument, SlidesEditReceipt, SlidesImageSpec, SlidesOperation,
    SlidesResolvedAnchor, SlidesRevision, SlidesTransaction, RESOURCE_LIMITS,
};
use crate::glass_slides_oracle::{self, SlidesOracleReport};
use crate::glass_slides_pdf::{PdfBrowser, PinnedChromium, SlidesPdfExport};
use crate::headless::ChromiumStatus;
use serde::{Deserialize, Serialize};
use sessions::{refused, save_working_version, WorkingSessions, HISTORY_RELEASED};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlidesPathRequest {
    pub path: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlidesRevisionRequest {
    pub path: String,
    pub expected_revision: SlidesRevision,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlidesRenderRequest {
    pub path: String,
    pub expected_revision: SlidesRevision,
    pub slide_index: usize,
    /// Faces, by `SlideRender::faces` name, whose `@font-face` rule the
    /// caller already holds from an earlier render.
    pub cached_faces: Vec<String>,
}

/// A slide render whose SVG leaves its faces out (`SLIDE_FACE_SLOT`): each
/// face's rule is 0.08–1.1 MB and the same in every render, so it crosses
/// IPC once, in `face_css`, and the caller fills the slot from its cache.
#[derive(Debug, Serialize)]
pub struct SlidesRenderResponse {
    #[serde(flatten)]
    pub render: SlideRender,
    /// The rule of each face in `render.faces` that `cached_faces` did not
    /// name, by face.
    pub face_css: BTreeMap<String, String>,
}

/// Check one slide of the revision the caller shows in a browser engine.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlidesLayoutOracleRequest {
    pub path: String,
    pub expected_revision: SlidesRevision,
    pub slide_index: usize,
}

/// Print the revision the caller shows to a PDF beside it
/// (`glass_slides_pdf`). No output path comes from the wire.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlidesExportPdfRequest {
    pub path: String,
    pub expected_revision: SlidesRevision,
    /// Export even when the PDF would not show some objects as the deck has
    /// them (`glass_slides_pdf::SlidesPdfGapKind`); the receipt then lists
    /// each.
    #[serde(default)]
    pub allow_gaps: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlidesResolveAnchorRequest {
    pub path: String,
    pub expected_revision: SlidesRevision,
    pub anchor: SlidesAnchor,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlidesApplyRequest {
    pub path: String,
    pub transaction: SlidesTransaction,
    #[serde(default)]
    pub save: SlidesSaveMode,
}

/// Insert a picture the user chose on top of a slide, as one verified batch
/// of its own. The reader names a FILE; the host reads it, so image bytes
/// never cross IPC as JSON and never enter the ledger.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlidesInsertImageRequest {
    pub path: String,
    pub base_revision: SlidesRevision,
    /// The slide part the picture goes on top of.
    pub part: String,
    pub image_path: String,
    pub alt_text: String,
    #[serde(default)]
    pub save: SlidesSaveMode,
}

/// Where a verified batch lands. Neither mode writes a file this process
/// did not fork: the presentation the user opened stays as it was.
#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SlidesSaveMode {
    /// Every batch is its own `_vNN` sibling.
    #[default]
    NewVersion,
    /// An editing session: the first batch forks the next `_vNN`, later
    /// batches to that fork save into it, and each can be undone.
    WorkingVersion,
}

#[derive(Debug, Serialize)]
pub struct SlidesApplyResponse {
    pub path: String,
    /// True when `path` is the working version this process forked
    /// earlier, overwritten rather than created.
    pub saved_in_place: bool,
    pub transaction: SlidesTransaction,
    pub receipt: SlidesEditReceipt,
    /// Whether `path` can undo or redo an applied batch now. Always false
    /// for a new version, which has no editing session.
    pub can_undo: bool,
    pub can_redo: bool,
}

/// Undo or redo one applied batch in a working version, composed against
/// the revision the caller shows.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlidesHistoryRequest {
    pub path: String,
    pub expected_revision: SlidesRevision,
}

#[derive(Debug, Serialize)]
pub struct SlidesHistoryResponse {
    /// The working version's revision after the step.
    pub revision: SlidesRevision,
    pub can_undo: bool,
    pub can_redo: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HistoryStep {
    Undo,
    Redo,
}

fn working_sessions() -> &'static Mutex<WorkingSessions> {
    static SESSIONS: OnceLock<Mutex<WorkingSessions>> = OnceLock::new();
    SESSIONS.get_or_init(Default::default)
}

fn lock(
    sessions: &Mutex<WorkingSessions>,
) -> Result<std::sync::MutexGuard<'_, WorkingSessions>, String> {
    sessions
        .lock()
        .map_err(|_| "GlassSlides editing sessions are unavailable; restart GlassWork".to_string())
}

/// Why a presentation did not open, tagged with `kind` so the reader can
/// tell a file that is gone (`missing`, answered with its earlier-version
/// recovery) from one it cannot read (`failed`, shown with the message)
/// without matching the message.
#[derive(Debug, Serialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SlidesOpenError {
    Missing,
    Failed { message: String },
}

fn path(value: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(value.trim());
    if !path
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| {
            matches!(
                value.to_ascii_lowercase().as_str(),
                "pptx" | "pptm" | "potx"
            )
        })
    {
        return Err(
            "GlassSlides opens PPTX, PPTM, and POTX packages; open legacy PPT in PowerPoint".into(),
        );
    }
    let metadata = std::fs::metadata(&path)
        .map_err(|error| format!("Could not open presentation: {error}"))?;
    // Reject before reading the bytes, against the engine's own ceiling.
    // `SlidesDocument::open` enforces the same number, but only after the
    // whole file is in memory — which is the thing this guard exists to avoid.
    if !metadata.is_file() || metadata.len() > crate::glass_slides::MAX_SOURCE_BYTES as u64 {
        return Err(format!(
            "Presentation must be a local file no larger than {} MiB",
            crate::glass_slides::MAX_SOURCE_BYTES / (1024 * 1024)
        ));
    }
    Ok(path)
}

fn read(value: &str) -> Result<SlidesDocument, String> {
    SlidesDocument::open(
        std::fs::read(path(value)?).map_err(|error| crate::utils::describe_read_error(&error))?,
    )
    .map_err(|error| error.to_string())
}

fn open(value: &str) -> Result<SlidesDescriptor, SlidesOpenError> {
    if matches!(Path::new(value.trim()).try_exists(), Ok(false)) {
        return Err(SlidesOpenError::Missing);
    }
    read(value)
        .map(|document| document.descriptor().clone())
        .map_err(|message| SlidesOpenError::Failed { message })
}

/// The document the reader shows, from `bytes` just read at `revision`:
/// borrowed from `held` when that is a working version whose history this
/// process holds at the same revision, else reopened from `bytes`. The
/// opened source and a released history are always reopened.
fn shown<'a>(
    held: Option<&'a WorkingSessions>,
    source: &Path,
    revision: &SlidesRevision,
    bytes: Vec<u8>,
) -> Result<Cow<'a, SlidesDocument>, String> {
    if let Some(document) = held.and_then(|held| held.held(source, revision)) {
        return Ok(Cow::Borrowed(document));
    }
    SlidesDocument::open(bytes)
        .map(Cow::Owned)
        .map_err(|error| error.to_string())
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_slides_open(
    request: SlidesPathRequest,
) -> Result<SlidesDescriptor, SlidesOpenError> {
    tauri::async_runtime::spawn_blocking(move || open(&request.path))
        .await
        .map_err(|error| SlidesOpenError::Failed {
            message: error.to_string(),
        })?
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_slides_render(
    request: SlidesRenderRequest,
) -> Result<SlidesRenderResponse, String> {
    tauri::async_runtime::spawn_blocking(move || render(request, working_sessions()))
        .await
        .map_err(|error| error.to_string())?
}

/// Render a slide of the file the caller shows. A working version whose
/// history is held renders from it; anything else is reopened. The render
/// never waits for an apply or undo holding the sessions: it reopens.
fn render(
    request: SlidesRenderRequest,
    sessions: &Mutex<WorkingSessions>,
) -> Result<SlidesRenderResponse, String> {
    let source = path(&request.path)?;
    let bytes =
        std::fs::read(&source).map_err(|error| crate::utils::describe_read_error(&error))?;
    if SlidesRevision::of(&bytes) != request.expected_revision {
        return Err("Presentation changed outside GlassWork; reload before rendering".into());
    }
    // Hold the guard only while rendering from it: a reopen must not delay
    // an apply or undo.
    let held = sessions
        .try_lock()
        .ok()
        .filter(|held| held.held(&source, &request.expected_revision).is_some());
    let render = shown(held.as_deref(), &source, &request.expected_revision, bytes)?
        .render_with(request.slide_index, SlideFaceEmbedding::Referenced)
        .map_err(|error| error.to_string())?;
    drop(held);
    let face_css = render
        .faces
        .iter()
        .filter(|face| !request.cached_faces.contains(face))
        .map(|face| {
            slide_face_css(face)
                .map(|css| (face.clone(), css.to_owned()))
                .ok_or_else(|| format!("The render names {face}, which is not a bundled face"))
        })
        .collect::<Result<_, String>>()?;
    Ok(SlidesRenderResponse { render, face_css })
}

/// Evaluate every assertion the deck stores against the revision the caller
/// shows, as the Review tab lists them. A working version whose history is
/// held is evaluated from it; anything else is reopened. Refuses when the
/// file is no longer that revision.
#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_slides_check_assertions(
    request: SlidesRevisionRequest,
) -> Result<Vec<SlidesAssertionResult>, String> {
    tauri::async_runtime::spawn_blocking(move || check_assertions(request, working_sessions()))
        .await
        .map_err(|error| error.to_string())?
}

fn check_assertions(
    request: SlidesRevisionRequest,
    sessions: &Mutex<WorkingSessions>,
) -> Result<Vec<SlidesAssertionResult>, String> {
    let source = path(&request.path)?;
    let bytes =
        std::fs::read(&source).map_err(|error| crate::utils::describe_read_error(&error))?;
    if SlidesRevision::of(&bytes) != request.expected_revision {
        return Err(
            "Presentation changed outside GlassWork; reload before checking its assertions".into(),
        );
    }
    let held = sessions
        .try_lock()
        .ok()
        .filter(|held| held.held(&source, &request.expected_revision).is_some());
    let results =
        shown(held.as_deref(), &source, &request.expected_revision, bytes)?.evaluate_assertions();
    Ok(results)
}

/// The Review tab's "Check layout in browser engine": whether the pinned
/// Chromium lays out the slide's measured text lines as wide as the preview
/// measured them (`glass_slides_oracle`). Asking is an explicit first need,
/// so, as a chart or a PDF export does, it asks for the one-time download of
/// the pinned browser (starting it once the user allows it), but only for a
/// request that passes its checks on a slide with measured text; until the
/// download lands the report is `stale`. Refuses when the file is no longer
/// the revision the caller shows.
#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_slides_layout_oracle(
    request: SlidesLayoutOracleRequest,
) -> Result<SlidesOracleReport, String> {
    tauri::async_runtime::spawn_blocking(move || {
        layout_oracle(request, working_sessions(), || {
            crate::headless::chromium::resolve(true)
        })
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Render and pair the slide's lines from the shown revision (a held
/// working version, else reopened), then release the sessions before the
/// browser runs, so its bounded wait never delays an apply or undo. `probe`
/// resolves the browser only once the request passed its checks and the
/// slide has lines to compare.
fn layout_oracle(
    request: SlidesLayoutOracleRequest,
    sessions: &Mutex<WorkingSessions>,
    probe: impl FnOnce() -> ChromiumStatus,
) -> Result<SlidesOracleReport, String> {
    let source = path(&request.path)?;
    let bytes =
        std::fs::read(&source).map_err(|error| crate::utils::describe_read_error(&error))?;
    if SlidesRevision::of(&bytes) != request.expected_revision {
        return Err(
            "Presentation changed outside GlassWork; reload before checking its layout".into(),
        );
    }
    let held = sessions
        .try_lock()
        .ok()
        .filter(|held| held.held(&source, &request.expected_revision).is_some());
    let input = glass_slides_oracle::prepare(
        &*shown(held.as_deref(), &source, &request.expected_revision, bytes)?,
        request.slide_index,
    )?;
    drop(held);
    Ok(glass_slides_oracle::check(input, probe))
}

/// File > Export PDF: print the shown revision through the pinned Chromium
/// to the next free `.pdf` sibling, after the gap, layout and read-back
/// gates `glass_slides_pdf` describes. Like a chart, it may start
/// the browser's one-time download; until that lands it refuses and writes
/// nothing.
#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_slides_export_pdf(
    request: SlidesExportPdfRequest,
) -> Result<SlidesPdfExport, String> {
    tauri::async_runtime::spawn_blocking(move || {
        export_pdf(request, working_sessions(), &PinnedChromium)
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Export the shown revision (a held working version, else reopened). The
/// held document is copied so the sessions are released before the browser
/// runs: printing never delays an apply or undo.
fn export_pdf(
    request: SlidesExportPdfRequest,
    sessions: &Mutex<WorkingSessions>,
    browser: &dyn PdfBrowser,
) -> Result<SlidesPdfExport, String> {
    let source = path(&request.path)?;
    let bytes =
        std::fs::read(&source).map_err(|error| crate::utils::describe_read_error(&error))?;
    if SlidesRevision::of(&bytes) != request.expected_revision {
        return Err("Presentation changed outside GlassWork; reload before exporting".into());
    }
    let held = sessions
        .try_lock()
        .ok()
        .filter(|held| held.held(&source, &request.expected_revision).is_some());
    let document = shown(held.as_deref(), &source, &request.expected_revision, bytes)?.into_owned();
    drop(held);
    crate::glass_slides_pdf::export(&document, &source, request.allow_gaps, browser)
}

/// Where a citation's slide object is in the file, read fresh: a citation is
/// followed once per click, not per keystroke, so rereading is affordable.
/// Refuses when the file is no longer the revision the caller shows.
#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_slides_resolve_anchor(
    request: SlidesResolveAnchorRequest,
) -> Result<SlidesResolvedAnchor, String> {
    tauri::async_runtime::spawn_blocking(move || resolve_anchor(request))
        .await
        .map_err(|error| error.to_string())?
}

fn resolve_anchor(request: SlidesResolveAnchorRequest) -> Result<SlidesResolvedAnchor, String> {
    let document = read(&request.path)?;
    if document.revision() != &request.expected_revision {
        return Err(
            "Presentation changed outside GlassWork; reload before following the citation".into(),
        );
    }
    Ok(document.resolve_anchor(&request.anchor)?)
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_slides_file_status(request: SlidesRevisionRequest) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !PathBuf::from(&request.path).exists() {
            return Ok("missing".to_string());
        }
        let bytes = std::fs::read(path(&request.path)?)
            .map_err(|error| crate::utils::describe_read_error(&error))?;
        Ok(if SlidesRevision::of(&bytes) == request.expected_revision {
            "unchanged"
        } else {
            "changed"
        }
        .to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_slides_open_external(
    app: tauri::AppHandle,
    request: SlidesPathRequest,
) -> Result<(), String> {
    crate::artifact_export::open(app, path(&request.path)?.to_string_lossy().into_owned())
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_slides_apply(
    request: SlidesApplyRequest,
) -> Result<SlidesApplyResponse, String> {
    tauri::async_runtime::spawn_blocking(move || apply(request, working_sessions()))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_slides_insert_image(
    request: SlidesInsertImageRequest,
) -> Result<SlidesApplyResponse, String> {
    tauri::async_runtime::spawn_blocking(move || insert_image(request, working_sessions()))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_slides_undo(
    request: SlidesHistoryRequest,
) -> Result<SlidesHistoryResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        step(request, HistoryStep::Undo, working_sessions())
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_slides_redo(
    request: SlidesHistoryRequest,
) -> Result<SlidesHistoryResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        step(request, HistoryStep::Redo, working_sessions())
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Who a reader edit is attributed to: the OS login name.
fn host_actor() -> String {
    std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" })
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "GlassWork user".into())
}

/// The opened presentation is never written: a verified batch lands in the
/// next free `_vNN` sibling, or — in an editing session — in the working
/// version this process forked earlier. No output path comes from the wire.
fn apply(
    request: SlidesApplyRequest,
    sessions: &Mutex<WorkingSessions>,
) -> Result<SlidesApplyResponse, String> {
    let source = path(&request.path)?;
    let mut transaction = request.transaction;
    transaction.actor = Some(host_actor());
    // Read under the lock: a second apply to the same working version then
    // sees the first one's bytes and refuses, instead of restarting its
    // history from bytes that are about to be replaced.
    let mut sessions = lock(sessions)?;
    let bytes =
        std::fs::read(&source).map_err(|error| crate::utils::describe_read_error(&error))?;
    let in_place = request.save == SlidesSaveMode::WorkingVersion && sessions.is_forked(&source);
    let (output, receipt) = if in_place {
        if transaction.base_revision != SlidesRevision::of(&bytes) {
            return Err("Presentation changed outside GlassWork; reload before applying".into());
        }
        let receipt = sessions
            .resume(&source, &bytes)?
            .apply_if(&transaction, |written, _| {
                save_working_version(&source, &bytes, written.source_bytes()).map_err(refused)
            })
            .map_err(|error| error.to_string())?;
        (source, receipt)
    } else if request.save == SlidesSaveMode::WorkingVersion {
        let document = SlidesDocument::open(bytes).map_err(|error| error.to_string())?;
        let mut history = WorkingSessions::start(document)?;
        let mut forked = None;
        let receipt = history
            .apply_if(&transaction, |written, _| {
                forked = Some(
                    crate::storage::artifact_versions::write_next_version(
                        &source,
                        written.source_bytes(),
                    )
                    .map_err(refused)?,
                );
                Ok(())
            })
            .map_err(|error| error.to_string())?;
        let forked = forked.ok_or("The batch changed nothing; no file was written")?;
        sessions.insert(forked.clone(), history);
        (forked, receipt)
    } else {
        let document = SlidesDocument::open(bytes).map_err(|error| error.to_string())?;
        let (written, receipt) = document.apply(&transaction)?;
        if !receipt.verification.passed {
            return Err("Presentation verification failed; no file was written".into());
        }
        let output =
            crate::storage::artifact_versions::write_next_version(&source, written.source_bytes())?;
        (output, receipt)
    };
    let (can_undo, can_redo) = if request.save == SlidesSaveMode::WorkingVersion {
        sessions.steps(&output)
    } else {
        (false, false)
    };
    Ok(SlidesApplyResponse {
        path: output.to_string_lossy().into_owned(),
        saved_in_place: in_place,
        transaction,
        receipt,
        can_undo,
        can_redo,
    })
}

/// Read the picture the user picked and apply it as `insert_image` at its
/// natural size, fitted to the slide and centred; the core checks the
/// encoding, size and description. The response's transaction is the one
/// that ran with the image bytes LEFT OUT: a ledger row records that a
/// picture was inserted, and the receipt's check names its media part and
/// SHA-256, not megabytes of pixels as JSON numbers. Such a row cannot be
/// replayed without the picture, and the core says so when asked to.
fn insert_image(
    request: SlidesInsertImageRequest,
    sessions: &Mutex<WorkingSessions>,
) -> Result<SlidesApplyResponse, String> {
    let image_path = PathBuf::from(request.image_path.trim());
    let is_image = image_path
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| {
            ["png", "jpg", "jpeg"]
                .iter()
                .any(|extension| value.eq_ignore_ascii_case(extension))
        });
    if !image_path.is_file() || !is_image {
        return Err(format!(
            "Choose a PNG or JPEG image file: {}",
            image_path.display()
        ));
    }
    // Reject before reading the bytes, against the engine's own bound.
    let limit = RESOURCE_LIMITS.max_image_preview_bytes;
    let size = std::fs::metadata(&image_path)
        .map_err(|error| format!("Could not read the picture: {error}"))?
        .len();
    if size > limit as u64 {
        return Err(format!(
            "The picture is larger than {} MiB; resize it and try again",
            limit / (1024 * 1024)
        ));
    }
    let bytes = std::fs::read(&image_path)
        .map_err(|error| format!("Could not read the picture: {error}"))?;
    let transaction = SlidesTransaction {
        base_revision: request.base_revision,
        actor: None,
        edits: vec![SlidesOperation::InsertImage {
            part: request.part,
            rect: None,
            image: SlidesImageSpec {
                bytes,
                alt_text: request.alt_text,
            },
        }],
    };
    let mut response = apply(
        SlidesApplyRequest {
            path: request.path,
            transaction,
            save: request.save,
        },
        sessions,
    )?;
    for edit in &mut response.transaction.edits {
        if let SlidesOperation::InsertImage { image, .. } = edit {
            image.bytes.clear();
        }
    }
    Ok(response)
}

/// Restore the working version to the bytes before (undo) or after (redo)
/// one applied batch. Refuses for a file this process did not fork, a file
/// changed on disk, or a history released to bound memory.
fn step(
    request: SlidesHistoryRequest,
    direction: HistoryStep,
    sessions: &Mutex<WorkingSessions>,
) -> Result<SlidesHistoryResponse, String> {
    let source = path(&request.path)?;
    let mut sessions = lock(sessions)?;
    if !sessions.is_forked(&source) {
        return Err(
            "Undo and redo work in the version this editing session saved. Earlier files are in Versions"
                .into(),
        );
    }
    let bytes =
        std::fs::read(&source).map_err(|error| crate::utils::describe_read_error(&error))?;
    if SlidesRevision::of(&bytes) != request.expected_revision {
        return Err(
            "Presentation changed outside GlassWork; reload before undoing or redoing".into(),
        );
    }
    let history = sessions.history(&source).ok_or(HISTORY_RELEASED)?;
    let live = history.document().map_err(|error| error.to_string())?;
    if live.revision() != &request.expected_revision {
        return Err(
            "This file no longer matches its undo history. Earlier files are in Versions".into(),
        );
    }
    let moved = match direction {
        HistoryStep::Undo => history.undo(&request.expected_revision),
        HistoryStep::Redo => history.redo(&request.expected_revision),
    }
    .map_err(|error| error.to_string())?;
    let restored = history
        .document()
        .map_err(|error| error.to_string())?
        .source_bytes();
    if let Err(error) = save_working_version(&source, &bytes, restored) {
        // Nothing was written: step the history back so it still
        // describes the file. If that fails too, say so now; the next
        // step would refuse on the live-revision check anyway.
        let rolled_back = match direction {
            HistoryStep::Undo => history.redo(&moved),
            HistoryStep::Redo => history.undo(&moved),
        };
        return Err(match rolled_back {
            Ok(_) => error,
            Err(_) => format!(
                "{error}. This file no longer matches its undo history. Earlier files are in Versions"
            ),
        });
    }
    let (can_undo, can_redo) = sessions.steps(&source);
    Ok(SlidesHistoryResponse {
        revision: moved,
        can_undo,
        can_redo,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tauri::async_runtime::block_on;

    /// A render's faces cross IPC once: the first render of report.pptx
    /// carries each face's rule, a render naming them as cached carries
    /// none, and filling the slot from either gives the core's inline SVG.
    #[test]
    fn a_render_sends_each_face_the_caller_lacks_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.pptx");
        let bytes = include_bytes!("../../fixtures/slides/report.pptx");
        std::fs::write(&path, bytes).unwrap();
        let inline = SlidesDocument::open(bytes.to_vec())
            .unwrap()
            .render(0)
            .unwrap();
        let path = path.to_string_lossy().into_owned();
        let revision = block_on(glass_slides_open(SlidesPathRequest { path: path.clone() }))
            .unwrap()
            .revision;
        let render = |cached_faces: Vec<String>| {
            block_on(glass_slides_render(SlidesRenderRequest {
                path: path.clone(),
                expected_revision: revision.clone(),
                slide_index: 0,
                cached_faces,
            }))
            .unwrap()
        };
        let first = render(Vec::new());
        assert_eq!(first.render.faces, inline.faces);
        assert_eq!(
            first.face_css.keys().collect::<Vec<_>>(),
            inline.faces.iter().collect::<Vec<_>>()
        );
        let (cached, uncached) = inline.faces.split_at(1);
        let partly = render(cached.to_vec());
        assert_eq!(
            partly.face_css.keys().collect::<Vec<_>>(),
            uncached.iter().collect::<Vec<_>>()
        );
        let later = render(inline.faces.clone());
        assert!(later.face_css.is_empty());
        let filled = later.render.svg.replacen(
            crate::glass_slides::SLIDE_FACE_SLOT,
            &format!(
                "<style>{}</style>",
                inline
                    .faces
                    .iter()
                    .map(|face| first.face_css[face].as_str())
                    .collect::<String>()
            ),
            1,
        );
        assert_eq!(filled, inline.svg);
        // The render the webview receives after the first is a few kB.
        let json = serde_json::to_vec(&later).unwrap();
        assert!(json.len() * 100 < serde_json::to_vec(&inline).unwrap().len());
    }

    /// A citation to report.pptx's table resolves to slide 2 in the file
    /// the caller shows; a changed file or a stale anchor refuses.
    #[test]
    fn resolve_anchor_reads_the_shown_revision_and_refuses_otherwise() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.pptx");
        std::fs::write(&path, include_bytes!("../../fixtures/slides/report.pptx")).unwrap();
        let path = path.to_string_lossy().into_owned();
        let descriptor =
            block_on(glass_slides_open(SlidesPathRequest { path: path.clone() })).unwrap();
        let table = descriptor.slides[1]
            .shapes
            .iter()
            .find(|shape| shape.name == "Table 2")
            .unwrap()
            .anchor
            .clone();
        let resolve = |expected_revision: &SlidesRevision, anchor: &SlidesAnchor| {
            block_on(glass_slides_resolve_anchor(SlidesResolveAnchorRequest {
                path: path.clone(),
                expected_revision: expected_revision.clone(),
                anchor: anchor.clone(),
            }))
        };
        let resolved = resolve(&descriptor.revision, &table).unwrap();
        assert_eq!((resolved.slide_index, resolved.anchor), (1, table.clone()));

        let stale = SlidesAnchor {
            shape_id: "99".into(),
            ..table.clone()
        };
        assert!(resolve(&descriptor.revision, &stale)
            .unwrap_err()
            .contains("No slide in this revision holds this object"));

        let mut changed = descriptor.revision.clone();
        changed.content_hash.push('0');
        assert!(resolve(&changed, &table)
            .unwrap_err()
            .contains("changed outside GlassWork"));
    }

    /// The layout check reads the revision the caller shows and, with no
    /// browser ready, reports stale without starting one; a changed file or
    /// a slide outside the deck refuses before the browser is resolved, so
    /// a refused click never starts the download.
    #[test]
    fn layout_oracle_checks_the_shown_revision_and_is_stale_without_a_browser() {
        use crate::glass_slides_oracle::SlidesOracleStatus;
        use std::cell::Cell;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.pptx");
        std::fs::write(&path, include_bytes!("../../fixtures/slides/report.pptx")).unwrap();
        let path = path.to_string_lossy().into_owned();
        let revision = block_on(glass_slides_open(SlidesPathRequest { path: path.clone() }))
            .unwrap()
            .revision;
        let probes = Cell::new(0);
        let oracle = |expected_revision: SlidesRevision, slide_index| {
            layout_oracle(
                SlidesLayoutOracleRequest {
                    path: path.clone(),
                    expected_revision,
                    slide_index,
                },
                working_sessions(),
                || {
                    probes.set(probes.get() + 1);
                    ChromiumStatus::NotInstalled {
                        revision: crate::headless::chromium::PINNED_REVISION,
                        approx_mb: crate::headless::chromium::APPROX_DOWNLOAD_MB,
                    }
                },
            )
        };
        let report = oracle(revision.clone(), 0).unwrap();
        assert_eq!(report.status, SlidesOracleStatus::Stale, "{report:?}");
        assert!(report.detail.contains("not installed"), "{report:?}");
        assert_eq!(probes.get(), 1);
        assert!(oracle(revision.clone(), 9)
            .unwrap_err()
            .contains("outside the deck"));
        let mut changed = revision;
        changed.content_hash.push('0');
        assert!(oracle(changed, 0)
            .unwrap_err()
            .contains("changed outside GlassWork"));
        assert_eq!(probes.get(), 1, "a refused request resolved the browser");
    }

    /// File > Export PDF prints the revision the caller shows: a changed
    /// file refuses before the browser is resolved, and with no browser the
    /// export says the renderer is unavailable and writes nothing.
    #[test]
    fn export_pdf_prints_the_shown_revision_and_writes_nothing_without_a_browser() {
        use crate::glass_slides_oracle::OracleInput;
        use crate::headless::HeadlessError;
        use std::cell::Cell;
        struct NoBrowser(Cell<usize>);
        impl PdfBrowser for NoBrowser {
            fn status(&self) -> ChromiumStatus {
                self.0.set(self.0.get() + 1);
                ChromiumStatus::NotInstalled {
                    revision: crate::headless::chromium::PINNED_REVISION,
                    approx_mb: crate::headless::chromium::APPROX_DOWNLOAD_MB,
                }
            }
            fn check_layout(&self, _: OracleInput, _: &ChromiumStatus) -> SlidesOracleReport {
                unreachable!("no browser was ready")
            }
            fn print(&self, _: String) -> Result<Vec<u8>, HeadlessError> {
                unreachable!("no browser was ready")
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.pptx");
        std::fs::write(&path, include_bytes!("../../fixtures/slides/report.pptx")).unwrap();
        let path = path.to_string_lossy().into_owned();
        let revision = block_on(glass_slides_open(SlidesPathRequest { path: path.clone() }))
            .unwrap()
            .revision;
        let browser = NoBrowser(Cell::new(0));
        let export = |expected_revision| {
            export_pdf(
                SlidesExportPdfRequest {
                    path: path.clone(),
                    expected_revision,
                    allow_gaps: false,
                },
                working_sessions(),
                &browser,
            )
        };
        let mut changed = revision.clone();
        changed.content_hash.push('0');
        assert!(export(changed)
            .unwrap_err()
            .contains("reload before exporting"));
        assert_eq!(browser.0.get(), 0, "a refused request resolved the browser");
        let error = export(revision).unwrap_err();
        assert!(
            error.starts_with("The PDF renderer is unavailable"),
            "{error}"
        );
        assert_eq!(browser.0.get(), 1);
        let written: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(written.len(), 1, "only the deck is there");
    }

    /// The Review tab's check evaluates every assertion the file the caller
    /// shows stores; a changed file refuses.
    #[test]
    fn check_assertions_evaluates_the_shown_revision_and_refuses_otherwise() {
        use crate::glass_slides::{
            SlidesAssertion, SlidesAssertionPredicate, SlidesAssertionScope, SlidesAssertionStatus,
        };
        let source =
            SlidesDocument::open(include_bytes!("../../fixtures/slides/report.pptx").to_vec())
                .unwrap();
        let edits = [
            ("titled", SlidesAssertionPredicate::HasTitle {}),
            ("linked", SlidesAssertionPredicate::LinkedFigureResolves {}),
        ]
        .into_iter()
        .map(|(id, predicate)| SlidesOperation::AddAssertion {
            assertion: SlidesAssertion {
                id: id.into(),
                scope: SlidesAssertionScope::Deck {},
                predicate,
            },
        })
        .collect();
        let (document, _) = source
            .apply(&SlidesTransaction {
                base_revision: source.revision().clone(),
                actor: None,
                edits,
            })
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("asserted.pptx");
        std::fs::write(&path, document.source_bytes()).unwrap();
        let path = path.to_string_lossy().into_owned();
        let check = |expected_revision: SlidesRevision| {
            block_on(glass_slides_check_assertions(SlidesRevisionRequest {
                path: path.clone(),
                expected_revision,
            }))
        };
        let results = check(document.revision().clone()).unwrap();
        let statuses: Vec<_> = results
            .iter()
            .map(|result| (result.assertion.id.as_str(), result.status))
            .collect();
        assert_eq!(
            statuses,
            [
                ("titled", SlidesAssertionStatus::Pass),
                ("linked", SlidesAssertionStatus::Stale)
            ]
        );
        assert!(check(source.revision().clone())
            .unwrap_err()
            .contains("changed outside GlassWork"));
    }
}

/// The reader's editing session: fork once, save in place, undo and redo
/// whole batches, and never write a file this process did not fork.
#[cfg(test)]
mod session_tests {
    use super::sessions::{save_working_version, WorkingSessions, HISTORY_RELEASED};
    use super::*;
    use crate::glass_slides::{SlidesCreateSlide, SlidesOperation};
    use std::path::Path;

    const REPORT: &[u8] = include_bytes!("../../fixtures/slides/report.pptx");

    fn deck(dir: &tempfile::TempDir, name: &str) -> String {
        let path = dir.path().join(name);
        std::fs::write(&path, REPORT).unwrap();
        path.to_string_lossy().into_owned()
    }

    fn bytes(path: &str) -> Vec<u8> {
        std::fs::read(path).unwrap()
    }

    /// A batch retitling slide 1 of whatever `path` holds now.
    fn retitle(path: &str, text: &str) -> SlidesTransaction {
        let document = SlidesDocument::open(bytes(path)).unwrap();
        let title = document.descriptor().slides[0]
            .shapes
            .iter()
            .find(|shape| shape.editable_text)
            .unwrap()
            .anchor
            .clone();
        SlidesTransaction {
            base_revision: document.revision().clone(),
            actor: None,
            edits: vec![SlidesOperation::SetText {
                anchor: title,
                text: text.into(),
            }],
        }
    }

    fn apply_in(
        sessions: &Mutex<WorkingSessions>,
        path: &str,
        text: &str,
        save: SlidesSaveMode,
    ) -> Result<SlidesApplyResponse, String> {
        apply(
            SlidesApplyRequest {
                path: path.into(),
                transaction: retitle(path, text),
                save,
            },
            sessions,
        )
    }

    fn step_in(
        sessions: &Mutex<WorkingSessions>,
        path: &str,
        direction: HistoryStep,
    ) -> Result<SlidesHistoryResponse, String> {
        step(
            SlidesHistoryRequest {
                path: path.into(),
                expected_revision: SlidesRevision::of(&bytes(path)),
            },
            direction,
            sessions,
        )
    }

    /// A picture is named by path, lands in the working version with its
    /// exact bytes and can be undone like any batch, and its pixels stay out
    /// of what the ledger records. A file that is not a PNG or JPEG, or is
    /// over the engine's bound, refuses before its bytes are read.
    #[test]
    fn a_picture_is_read_by_the_host_and_its_bytes_stay_out_of_the_ledger() {
        use sha2::Digest as _;
        let dir = tempfile::tempdir().unwrap();
        let source = deck(&dir, "board.pptx");
        let sessions = Mutex::new(WorkingSessions::default());
        let image_path = dir.path().join("chart.png");
        let mut encoded = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(120, 60)
            .write_to(&mut encoded, image::ImageFormat::Png)
            .unwrap();
        std::fs::write(&image_path, encoded.get_ref()).unwrap();
        let request = |path: &str, image_path: &Path| -> SlidesInsertImageRequest {
            // The wire names the reader sends.
            serde_json::from_value(serde_json::json!({
                "path": path,
                "base_revision": SlidesRevision::of(&bytes(path)),
                "part": "ppt/slides/slide1.xml",
                "image_path": image_path,
                "alt_text": "Quarterly chart",
                "save": "working_version",
            }))
            .unwrap()
        };
        let response = insert_image(request(&source, &image_path), &sessions).unwrap();
        assert!(response.receipt.verification.passed);
        assert!(!response.saved_in_place && response.can_undo);
        assert_ne!(response.path, source);
        assert_eq!(bytes(&source), REPORT);
        let saved = SlidesDocument::open(bytes(&response.path)).unwrap();
        let picture = saved.descriptor().slides[0].shapes.last().unwrap();
        assert_eq!(
            (picture.name.as_str(), picture.kind.as_str()),
            ("Picture 6", "image")
        );
        assert_eq!(
            response.receipt.created_shapes,
            std::slice::from_ref(&picture.anchor)
        );
        // 120 × 60 px is 90 × 45 pt, centred on the 720 × 405 pt slide.
        let rect = picture.rect.unwrap();
        assert_eq!(
            (rect.x, rect.y, rect.width, rect.height),
            (315.0, 180.0, 90.0, 45.0)
        );
        let hash = format!("{:x}", sha2::Sha256::digest(encoded.get_ref()));
        assert!(response.receipt.verification.checks[0].contains(&hash));
        let ledger = serde_json::to_string(&response.transaction).unwrap();
        assert!(
            ledger.contains(r#""op":"insert_image""#) && ledger.contains(r#""bytes":[]"#),
            "{ledger}"
        );
        assert!(
            ledger.len() < 1_000,
            "the ledger row carries pixels: {} bytes",
            ledger.len()
        );
        // A second picture saves into the working version, and undoes.
        let second = insert_image(request(&response.path, &image_path), &sessions).unwrap();
        assert!(second.saved_in_place && second.can_undo);
        assert_eq!(
            SlidesDocument::open(bytes(&response.path))
                .unwrap()
                .descriptor()
                .slides[0]
                .shapes
                .len(),
            6
        );
        step_in(&sessions, &response.path, HistoryStep::Undo).unwrap();
        assert_eq!(
            SlidesDocument::open(bytes(&response.path))
                .unwrap()
                .descriptor()
                .slides[0]
                .shapes
                .len(),
            5
        );

        let text = dir.path().join("notes.txt");
        std::fs::write(&text, "not an image").unwrap();
        let error = insert_image(request(&source, &text), &sessions).unwrap_err();
        assert!(error.contains("Choose a PNG or JPEG"), "{error}");
        let disguised = dir.path().join("fake.png");
        std::fs::write(&disguised, "not an image").unwrap();
        let error = insert_image(request(&source, &disguised), &sessions).unwrap_err();
        assert!(error.contains("Only PNG and JPEG"), "{error}");
        let huge = dir.path().join("huge.jpg");
        std::fs::File::create(&huge)
            .unwrap()
            .set_len(RESOURCE_LIMITS.max_image_preview_bytes as u64 + 1)
            .unwrap();
        let error = insert_image(request(&source, &huge), &sessions).unwrap_err();
        assert!(error.contains("larger than 8 MiB"), "{error}");
        // Only the source, the picture files and the one working version.
        let decks = std::fs::read_dir(dir.path())
            .unwrap()
            .filter(|entry| {
                entry
                    .as_ref()
                    .unwrap()
                    .path()
                    .extension()
                    .and_then(|value| value.to_str())
                    == Some("pptx")
            })
            .count();
        assert_eq!(decks, 2);
    }

    #[test]
    fn a_working_version_forks_once_saves_in_place_and_undoes_to_the_source_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let source = deck(&dir, "board.pptx");
        let sessions = Mutex::new(WorkingSessions::default());
        // The wire name the reader sends.
        let request: SlidesApplyRequest = serde_json::from_value(serde_json::json!({
            "path": source,
            "transaction": retitle(&source, "First batch"),
            "save": "working_version",
        }))
        .unwrap();
        let first = apply(request, &sessions).unwrap();
        let fork = dir.path().join("board_v02.pptx");
        assert_eq!(first.path, fork.to_string_lossy());
        assert!(!first.saved_in_place);
        assert_eq!((first.can_undo, first.can_redo), (true, false));
        let after_first = bytes(&first.path);

        let second = apply_in(
            &sessions,
            &first.path,
            "Second batch",
            SlidesSaveMode::WorkingVersion,
        )
        .unwrap();
        assert_eq!(second.path, first.path);
        assert!(second.saved_in_place);
        assert!(!dir.path().join("board_v03.pptx").exists());
        let after_second = bytes(&second.path);
        assert_ne!(after_second, after_first);
        assert_eq!(bytes(&source), REPORT, "the opened file is never written");

        let undone = step_in(&sessions, &first.path, HistoryStep::Undo).unwrap();
        assert_eq!(bytes(&first.path), after_first);
        assert_eq!(undone.revision, SlidesRevision::of(&after_first));
        assert_eq!((undone.can_undo, undone.can_redo), (true, true));
        let undone = step_in(&sessions, &first.path, HistoryStep::Undo).unwrap();
        assert_eq!(
            bytes(&first.path),
            REPORT,
            "undo restores the source bytes exactly"
        );
        assert_eq!((undone.can_undo, undone.can_redo), (false, true));
        assert!(step_in(&sessions, &first.path, HistoryStep::Undo)
            .unwrap_err()
            .contains("No retained revision"));

        let redone = step_in(&sessions, &first.path, HistoryStep::Redo).unwrap();
        assert_eq!(bytes(&first.path), after_first, "redo restores the edit");
        assert_eq!((redone.can_undo, redone.can_redo), (true, true));
        // A new batch after an undo drops what could be redone.
        let third = apply_in(
            &sessions,
            &first.path,
            "Third batch",
            SlidesSaveMode::WorkingVersion,
        )
        .unwrap();
        assert_eq!((third.can_undo, third.can_redo), (true, false));
    }

    fn render_in(
        sessions: &Mutex<WorkingSessions>,
        path: &str,
    ) -> Result<SlidesRenderResponse, String> {
        render(
            SlidesRenderRequest {
                path: path.into(),
                expected_revision: SlidesRevision::of(&bytes(path)),
                slide_index: 0,
                cached_faces: Vec::new(),
            },
            sessions,
        )
    }

    /// Whether the reader's document for `path` comes from a held history.
    fn from_history(sessions: &Mutex<WorkingSessions>, path: &str) -> bool {
        let file = bytes(path);
        let held = sessions.lock().unwrap();
        matches!(
            shown(
                Some(&held),
                Path::new(path),
                &SlidesRevision::of(&file),
                file
            ),
            Ok(Cow::Borrowed(_))
        )
    }

    /// A working version renders from its held history, the same slide a
    /// reopen draws; the opened source, a history released to bound memory,
    /// and a file changed outside GlassWork are read from disk.
    #[test]
    fn a_held_working_version_renders_without_reopening_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let source = deck(&dir, "board.pptx");
        let other = deck(&dir, "other.pptx");
        let sessions = Mutex::new(WorkingSessions::new(1, usize::MAX));
        let fork = apply_in(&sessions, &source, "Held", SlidesSaveMode::WorkingVersion)
            .unwrap()
            .path;
        assert!(from_history(&sessions, &fork));
        assert!(!from_history(&sessions, &source));
        let reopened = SlidesDocument::open(bytes(&fork))
            .unwrap()
            .render_with(0, SlideFaceEmbedding::Referenced)
            .unwrap()
            .svg;
        assert_eq!(render_in(&sessions, &fork).unwrap().render.svg, reopened);

        // Held at another revision: the file changed outside GlassWork.
        let held = bytes(&fork);
        let (outside, _) = SlidesDocument::open(held.clone())
            .unwrap()
            .apply(&retitle(&fork, "Outside"))
            .unwrap();
        std::fs::write(&fork, outside.source_bytes()).unwrap();
        assert!(!from_history(&sessions, &fork));
        assert_ne!(render_in(&sessions, &fork).unwrap().render.svg, reopened);
        let stale = SlidesRenderRequest {
            path: fork.clone(),
            expected_revision: SlidesRevision::of(REPORT),
            slide_index: 0,
            cached_faces: Vec::new(),
        };
        assert!(render(stale, &sessions)
            .unwrap_err()
            .contains("changed outside GlassWork"));

        // Forking a second deck releases the first history (one is held).
        std::fs::write(&fork, &held).unwrap();
        assert!(from_history(&sessions, &fork));
        let second = apply_in(&sessions, &other, "Second", SlidesSaveMode::WorkingVersion)
            .unwrap()
            .path;
        assert!(from_history(&sessions, &second));
        assert!(!from_history(&sessions, &fork));
        assert_eq!(render_in(&sessions, &fork).unwrap().render.svg, reopened);
    }

    #[test]
    fn an_external_change_refuses_the_write_and_undo() {
        let dir = tempfile::tempdir().unwrap();
        let source = deck(&dir, "board.pptx");
        let sessions = Mutex::new(WorkingSessions::default());
        let fork = apply_in(&sessions, &source, "Ours", SlidesSaveMode::WorkingVersion)
            .unwrap()
            .path;
        let ours = SlidesRevision::of(&bytes(&fork));
        let composed = retitle(&fork, "Stale batch");
        std::fs::write(&fork, b"another program saved here").unwrap();

        let error = apply(
            SlidesApplyRequest {
                path: fork.clone(),
                transaction: composed,
                save: SlidesSaveMode::WorkingVersion,
            },
            &sessions,
        )
        .unwrap_err();
        assert!(error.contains("changed outside GlassWork"), "{error}");
        let error = step(
            SlidesHistoryRequest {
                path: fork.clone(),
                expected_revision: ours,
            },
            HistoryStep::Undo,
            &sessions,
        )
        .unwrap_err();
        assert!(error.contains("changed outside GlassWork"), "{error}");
        assert_eq!(bytes(&fork), b"another program saved here");

        // A save that lands between the read and the write is not clobbered.
        let error = save_working_version(Path::new(&fork), REPORT, b"verified").unwrap_err();
        assert!(error.contains("nothing was written"), "{error}");
        assert_eq!(bytes(&fork), b"another program saved here");
    }

    /// Another program saves over the fork and the reader reloads it: a
    /// batch composed against those bytes saves in place, and undo returns
    /// to exactly what the other program wrote, not to our older history.
    #[test]
    fn a_batch_after_an_external_save_restarts_the_history_from_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let source = deck(&dir, "board.pptx");
        let sessions = Mutex::new(WorkingSessions::default());
        let fork = apply_in(&sessions, &source, "Ours", SlidesSaveMode::WorkingVersion)
            .unwrap()
            .path;
        let external = SlidesDocument::create(&[SlidesCreateSlide {
            title: "Theirs".into(),
            bullets: vec!["Saved by another program".into()],
            notes: vec![],
        }])
        .unwrap()
        .source_bytes()
        .to_vec();
        std::fs::write(&fork, &external).unwrap();

        let after = apply_in(
            &sessions,
            &fork,
            "On top of theirs",
            SlidesSaveMode::WorkingVersion,
        )
        .unwrap();
        assert!(after.saved_in_place);
        assert_eq!((after.can_undo, after.can_redo), (true, false));
        assert_ne!(bytes(&fork), external);
        let undone = step_in(&sessions, &fork, HistoryStep::Undo).unwrap();
        assert_eq!(bytes(&fork), external, "undo restores their bytes exactly");
        assert_eq!(undone.revision, SlidesRevision::of(&external));
        assert!(!undone.can_undo, "the history restarted at their save");
    }

    /// An undo whose write fails leaves the file and the history as they
    /// were, so the same undo succeeds once the file can be written.
    #[cfg(unix)]
    #[test]
    fn a_failed_undo_write_steps_the_history_back() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let source = deck(&dir, "board.pptx");
        let sessions = Mutex::new(WorkingSessions::default());
        let fork = apply_in(&sessions, &source, "First", SlidesSaveMode::WorkingVersion)
            .unwrap()
            .path;
        let after_first = bytes(&fork);
        apply_in(&sessions, &fork, "Second", SlidesSaveMode::WorkingVersion).unwrap();
        let after_second = bytes(&fork);
        // The atomic write stages a sibling temp file; a read-only folder
        // refuses it after the on-disk check has passed.
        let folder_mode = |mode| {
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(mode)).unwrap()
        };
        folder_mode(0o555);
        let refused = step_in(&sessions, &fork, HistoryStep::Undo);
        folder_mode(0o755);
        let error = refused.unwrap_err();
        assert!(
            error.contains("Could not save the working version"),
            "{error}"
        );
        assert!(!error.contains("no longer matches"), "{error}");
        assert_eq!(bytes(&fork), after_second);

        let undone = step_in(&sessions, &fork, HistoryStep::Undo).unwrap();
        assert_eq!(bytes(&fork), after_first);
        assert_eq!(undone.revision, SlidesRevision::of(&after_first));
    }

    #[test]
    fn a_path_the_process_did_not_fork_is_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let source = deck(&dir, "board.pptx");
        let sessions = Mutex::new(WorkingSessions::default());
        let first = apply_in(&sessions, &source, "One", SlidesSaveMode::WorkingVersion).unwrap();
        // The opened file is not a working version: it forks again.
        let again = apply_in(&sessions, &source, "Two", SlidesSaveMode::WorkingVersion).unwrap();
        assert_eq!(
            again.path,
            dir.path().join("board_v03.pptx").to_string_lossy()
        );
        assert!(!again.saved_in_place);
        assert_eq!(bytes(&source), REPORT);
        let error = step_in(&sessions, &source, HistoryStep::Undo).unwrap_err();
        assert!(error.contains("Earlier files are in Versions"), "{error}");
        assert_eq!(bytes(&source), REPORT);

        // After a restart the fork is just a file: the next batch forks anew.
        let restarted = Mutex::new(WorkingSessions::default());
        let before = bytes(&first.path);
        let forked = apply_in(
            &restarted,
            &first.path,
            "Three",
            SlidesSaveMode::WorkingVersion,
        )
        .unwrap();
        assert_eq!(
            forked.path,
            dir.path().join("board_v04.pptx").to_string_lossy()
        );
        assert_eq!(bytes(&first.path), before);
        assert!(step_in(&restarted, &first.path, HistoryStep::Undo).is_err());

        // A new version never starts an editing session.
        let versioned = apply_in(&sessions, &source, "Four", SlidesSaveMode::NewVersion).unwrap();
        assert_eq!(
            (versioned.saved_in_place, versioned.can_undo),
            (false, false)
        );
        assert!(step_in(&sessions, &versioned.path, HistoryStep::Undo).is_err());
    }

    #[test]
    fn eviction_releases_undo_honestly_and_keeps_saving_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let first = deck(&dir, "first.pptx");
        let second = deck(&dir, "second.pptx");
        let sessions = Mutex::new(WorkingSessions::new(1, usize::MAX));
        let first_fork = apply_in(&sessions, &first, "A", SlidesSaveMode::WorkingVersion)
            .unwrap()
            .path;
        let second_fork =
            apply_in(&sessions, &second, "B", SlidesSaveMode::WorkingVersion).unwrap();
        assert!(second_fork.can_undo);
        let before = bytes(&first_fork);
        assert_eq!(
            step_in(&sessions, &first_fork, HistoryStep::Undo).unwrap_err(),
            HISTORY_RELEASED
        );
        assert_eq!(bytes(&first_fork), before);
        // The fork is still this session's: the next batch saves into it,
        // and only that batch can be undone.
        let resumed =
            apply_in(&sessions, &first_fork, "A2", SlidesSaveMode::WorkingVersion).unwrap();
        assert!(resumed.saved_in_place && resumed.can_undo);
        let undone = step_in(&sessions, &first_fork, HistoryStep::Undo).unwrap();
        assert_eq!(bytes(&first_fork), before);
        assert!(!undone.can_undo);

        // A history larger than the byte budget is released at once.
        let tight = Mutex::new(WorkingSessions::new(8, 1));
        let third = deck(&dir, "third.pptx");
        let response = apply_in(&tight, &third, "C", SlidesSaveMode::WorkingVersion).unwrap();
        assert_eq!((response.can_undo, response.can_redo), (false, false));
        assert_eq!(
            step_in(&tight, &response.path, HistoryStep::Undo).unwrap_err(),
            HISTORY_RELEASED
        );
    }
}

#[cfg(test)]
mod perf {
    //! What the slides commands cost end to end. Every call re-reads the
    //! file: open, apply and a render of the opened file reopen it, a render
    //! of a working version whose history is held
    //! (`render_working_version_command_ms`) hashes it and renders from that
    //! history, and file_status hashes it. Every response crosses IPC as JSON. A render's payload is timed
    //! and sized with its faces already cached, as every render after the
    //! first of each face is; `first_render_payload_bytes` carries them.
    //! This records the numbers behind
    //! packages/glassslides/docs/evidence/2026-09-28-glassslides-costs.md and
    //! packages/glassslides/docs/evidence/2026-09-28-glassslides-cost-reduction.md and
    //! asserts nothing about time; the growth guards live in
    //! packages/glassslides/crates/glassslides-core/tests/perf.rs. Record in
    //! release:
    //! `cargo test --release --lib commands::glass_slides::perf -- --ignored --nocapture`
    use super::*;
    use crate::glass_slides::{SlidesCreateSlide, SlidesOperation};
    use serde_json::{json, Value};
    use std::time::Instant;
    use tauri::async_runtime::block_on;

    const ROUNDS: usize = 5;

    /// Milliseconds: the fastest and the median of `ROUNDS` runs.
    fn millis<T>(mut work: impl FnMut() -> T) -> Value {
        let mut samples: Vec<f64> = (0..ROUNDS)
            .map(|_| {
                let started = Instant::now();
                std::hint::black_box(work());
                started.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        samples.sort_by(f64::total_cmp);
        json!({ "min": samples[0], "median": samples[ROUNDS / 2] })
    }

    fn created(slides: usize) -> Vec<u8> {
        let spec: Vec<_> = (1..=slides)
            .map(|index| SlidesCreateSlide {
                title: format!("Slide {index}"),
                bullets: vec![
                    "Revenue increased 12%".into(),
                    "Cash generation improved".into(),
                ],
                notes: vec!["Speaker notes".into()],
            })
            .collect();
        SlidesDocument::create(&spec)
            .unwrap()
            .source_bytes()
            .to_vec()
    }

    /// `bytes` with its first slide duplicated until it has `slides`.
    fn grown(bytes: Vec<u8>, slides: usize) -> Vec<u8> {
        let mut document = SlidesDocument::open(bytes).unwrap();
        while document.descriptor().slides.len() < slides {
            let part = document.descriptor().slides[0].part.clone();
            let copies = (slides - document.descriptor().slides.len()).min(100);
            let transaction = SlidesTransaction {
                base_revision: document.revision().clone(),
                actor: None,
                edits: vec![SlidesOperation::DuplicateSlide { part, after: None }; copies],
            };
            document = document.apply(&transaction).unwrap().0;
        }
        document.source_bytes().to_vec()
    }

    #[test]
    #[ignore = "records command-path costs for the evidence file; run it in release with --ignored --nocapture"]
    fn record_command_costs() {
        let dir = tempfile::tempdir().unwrap();
        let report = std::fs::read(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/slides/report.pptx"),
        )
        .unwrap();
        for (label, bytes) in [
            ("report", report),
            ("created-8", created(8)),
            ("created-32", created(32)),
            ("grown-400", grown(created(32), 400)),
        ] {
            let path = dir.path().join(format!("{label}.pptx"));
            std::fs::write(&path, &bytes).unwrap();
            let path = path.to_string_lossy().into_owned();
            let open =
                || block_on(glass_slides_open(SlidesPathRequest { path: path.clone() })).unwrap();
            let descriptor = open();
            let revision = descriptor.revision.clone();
            let render = |cached_faces: &[String]| {
                block_on(glass_slides_render(SlidesRenderRequest {
                    path: path.clone(),
                    expected_revision: revision.clone(),
                    slide_index: 0,
                    cached_faces: cached_faces.to_vec(),
                }))
                .unwrap()
            };
            let faces = render(&[]).render.faces;
            let title = descriptor.slides[0]
                .shapes
                .iter()
                .find(|shape| {
                    shape
                        .placeholder
                        .as_deref()
                        .is_some_and(|placeholder| placeholder.starts_with("title:"))
                })
                .expect("slide 1 has a title");
            let transaction = SlidesTransaction {
                base_revision: revision.clone(),
                actor: None,
                edits: vec![SlidesOperation::SetText {
                    anchor: title.anchor.clone(),
                    text: "Retitled".into(),
                }],
            };
            let fork = block_on(glass_slides_apply(SlidesApplyRequest {
                path: path.clone(),
                transaction: transaction.clone(),
                save: SlidesSaveMode::WorkingVersion,
            }))
            .unwrap()
            .path;
            let fork_revision = SlidesRevision::of(&std::fs::read(&fork).unwrap());
            let fork_render = || SlidesRenderRequest {
                path: fork.clone(),
                expected_revision: fork_revision.clone(),
                slide_index: 0,
                cached_faces: faces.clone(),
            };
            let render_working_version_ms =
                millis(|| block_on(glass_slides_render(fork_render())).unwrap());
            let document = SlidesDocument::open(bytes.clone()).unwrap();
            let line = json!({
                "deck": label,
                "slides": descriptor.slides.len(),
                "source_bytes": bytes.len(),
                "open_command_ms": millis(open),
                "open_payload_bytes": serde_json::to_vec(&descriptor).unwrap().len(),
                "render_command_ms": millis(|| render(&faces)),
                "render_payload_bytes": serde_json::to_vec(&render(&faces)).unwrap().len(),
                "first_render_payload_bytes": serde_json::to_vec(&render(&[])).unwrap().len(),
                "render_on_open_document_ms": millis(|| document.render(0).unwrap()),
                "file_status_command_ms": millis(|| {
                    block_on(glass_slides_file_status(SlidesRevisionRequest {
                        path: path.clone(),
                        expected_revision: revision.clone(),
                    }))
                    .unwrap()
                }),
                "apply_command_ms": millis(|| {
                    block_on(glass_slides_apply(SlidesApplyRequest {
                        path: path.clone(),
                        transaction: transaction.clone(),
                        save: SlidesSaveMode::NewVersion,
                    }))
                    .unwrap()
                }),
                "render_working_version_command_ms": render_working_version_ms,
            });
            println!("GLASSSLIDES_COMMAND_COST {line}");
        }
    }
}

#[cfg(test)]
mod open_tests {
    use super::*;

    /// A gone file is refused as `{"kind":"missing"}`, the answer the reader
    /// shows its earlier-version recovery for; a file that is there but
    /// cannot be read stays `failed` with the host's message.
    #[test]
    fn open_refuses_a_presentation_that_is_not_on_disk_as_missing() {
        let dir = tempfile::tempdir().unwrap();
        let gone = dir.path().join("board_v02.pptx");
        let refusal = open(&gone.to_string_lossy()).unwrap_err();
        assert_eq!(refusal, SlidesOpenError::Missing);
        assert_eq!(
            serde_json::to_value(&refusal).unwrap(),
            serde_json::json!({ "kind": "missing" })
        );

        let broken = dir.path().join("board.pptx");
        std::fs::write(&broken, b"not a zip").unwrap();
        let refusal = serde_json::to_value(open(&broken.to_string_lossy()).unwrap_err()).unwrap();
        assert_eq!(refusal["kind"], "failed");
        assert!(!refusal["message"].as_str().unwrap().is_empty());
    }
}
