mod sessions;
mod shown;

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
use shown::{stage, Seen, ShownDecks};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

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

fn shown_decks() -> &'static Mutex<ShownDecks> {
    static DECKS: OnceLock<Mutex<ShownDecks>> = OnceLock::new();
    DECKS.get_or_init(Default::default)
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

/// Open the presentation and keep the document for the renders that follow,
/// unless it is a working version, whose history holds one already.
fn open(
    value: &str,
    sessions: &Mutex<WorkingSessions>,
    decks: &Mutex<ShownDecks>,
) -> Result<SlidesDescriptor, SlidesOpenError> {
    if matches!(Path::new(value.trim()).try_exists(), Ok(false)) {
        return Err(SlidesOpenError::Missing);
    }
    let opened = || {
        let source = path(value)?;
        let seen = Seen::at(&source);
        let document = SlidesDocument::open(
            std::fs::read(&source).map_err(|error| crate::utils::describe_read_error(&error))?,
        )
        .map_err(|error| error.to_string())?;
        let descriptor = document.descriptor().clone();
        if let Ok(mut decks) = decks.lock() {
            decks.checked(&source, seen, &descriptor.revision);
            if sessions
                .try_lock()
                .is_ok_and(|sessions| !sessions.is_forked(&source))
            {
                decks.hold(&source, document);
            }
        }
        Ok(descriptor)
    };
    opened().map_err(|message| SlidesOpenError::Failed { message })
}

/// How a read learned that the file is the revision the caller shows.
enum Checked {
    /// It has the size and modified time it had when it last hashed to it,
    /// or when this process wrote it.
    Unchanged,
    /// Its bytes, just read, hash to it.
    Read(Vec<u8>),
}

/// Whether the file at `source` is `expected`, or `None` when it is another
/// revision. Reads and hashes the file unless its size and modified time are
/// those it was last hashed or written with (`shown`).
fn check(
    source: &Path,
    expected: &SlidesRevision,
    decks: &Mutex<ShownDecks>,
) -> Result<Option<Checked>, String> {
    let seen = Seen::at(source);
    let known = decks
        .lock()
        .ok()
        .and_then(|decks| decks.revision(source, seen).cloned());
    if let Some(known) = known {
        return Ok((&known == expected).then_some(Checked::Unchanged));
    }
    let bytes = std::fs::read(source).map_err(|error| crate::utils::describe_read_error(&error))?;
    let revision = SlidesRevision::of(&bytes);
    if let Ok(mut decks) = decks.lock() {
        decks.checked(source, seen, &revision);
    }
    Ok((&revision == expected).then_some(Checked::Read(bytes)))
}

/// The document a read works on: a working version's, borrowed from its
/// history, or one opened from the file and shared with `ShownDecks`.
enum Shown<'a> {
    Working(&'a SlidesDocument),
    Opened(Arc<SlidesDocument>),
}

impl std::ops::Deref for Shown<'_> {
    type Target = SlidesDocument;
    fn deref(&self) -> &SlidesDocument {
        match self {
            Self::Working(document) => document,
            Self::Opened(document) => document,
        }
    }
}

impl Shown<'_> {
    /// The document, for use after the sessions are released.
    fn into_shared(self) -> Arc<SlidesDocument> {
        match self {
            Self::Working(document) => Arc::new(document.clone()),
            Self::Opened(document) => document,
        }
    }
}

/// The document the reader shows, for a file `checked` to be `revision`:
/// borrowed from `held` when that is a working version whose history this
/// process holds at that revision, else the one `decks` holds for it, else
/// opened from the file and held there. `changed` is the refusal when the
/// file turns out to be another revision after all.
fn shown<'a>(
    held: Option<&'a WorkingSessions>,
    decks: &Mutex<ShownDecks>,
    source: &Path,
    revision: &SlidesRevision,
    checked: Checked,
    changed: &str,
) -> Result<Shown<'a>, String> {
    if let Some(document) = held.and_then(|held| held.held(source, revision)) {
        // One may be held from a render that ran while an apply was busy or
        // after the history was released.
        if let Ok(mut decks) = decks.lock() {
            decks.release(source);
        }
        return Ok(Shown::Working(document));
    }
    let kept = decks
        .lock()
        .ok()
        .and_then(|mut decks| decks.document(source, revision));
    if let Some(document) = kept {
        return Ok(Shown::Opened(document));
    }
    let bytes = match checked {
        Checked::Read(bytes) => bytes,
        Checked::Unchanged => {
            std::fs::read(source).map_err(|error| crate::utils::describe_read_error(&error))?
        }
    };
    let document = SlidesDocument::open(bytes).map_err(|error| error.to_string())?;
    // Opening hashed the bytes: a file trusted by its stamp is still checked.
    if document.revision() != revision {
        return Err(changed.into());
    }
    Ok(Shown::Opened(match decks.lock() {
        Ok(mut decks) => decks.hold(source, document),
        Err(_) => Arc::new(document),
    }))
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_slides_open(
    request: SlidesPathRequest,
) -> Result<SlidesDescriptor, SlidesOpenError> {
    tauri::async_runtime::spawn_blocking(move || {
        open(&request.path, working_sessions(), shown_decks())
    })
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
    tauri::async_runtime::spawn_blocking(move || render(request, working_sessions(), shown_decks()))
        .await
        .map_err(|error| error.to_string())?
}

/// Render a slide of the file the caller shows. A working version whose
/// history is held renders from it; anything else renders from the document
/// `decks` holds for it, opened once. The render never waits for an apply or
/// undo holding the sessions: it uses `decks` instead.
fn render(
    request: SlidesRenderRequest,
    sessions: &Mutex<WorkingSessions>,
    decks: &Mutex<ShownDecks>,
) -> Result<SlidesRenderResponse, String> {
    let source = path(&request.path)?;
    let changed = "Presentation changed outside GlassWork; reload before rendering";
    let checked = check(&source, &request.expected_revision, decks)?.ok_or(changed)?;
    // Hold the guard only while rendering from it: a reopen must not delay
    // an apply or undo.
    let held = sessions
        .try_lock()
        .ok()
        .filter(|held| held.held(&source, &request.expected_revision).is_some());
    let render = shown(
        held.as_deref(),
        decks,
        &source,
        &request.expected_revision,
        checked,
        changed,
    )?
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
/// shows, as the Review tab lists them, from the document a render of it
/// uses (`shown`). Refuses when the file is no longer that revision.
#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_slides_check_assertions(
    request: SlidesRevisionRequest,
) -> Result<Vec<SlidesAssertionResult>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        check_assertions(request, working_sessions(), shown_decks())
    })
    .await
    .map_err(|error| error.to_string())?
}

fn check_assertions(
    request: SlidesRevisionRequest,
    sessions: &Mutex<WorkingSessions>,
    decks: &Mutex<ShownDecks>,
) -> Result<Vec<SlidesAssertionResult>, String> {
    let source = path(&request.path)?;
    let changed = "Presentation changed outside GlassWork; reload before checking its assertions";
    let checked = check(&source, &request.expected_revision, decks)?.ok_or(changed)?;
    let held = sessions
        .try_lock()
        .ok()
        .filter(|held| held.held(&source, &request.expected_revision).is_some());
    let results = shown(
        held.as_deref(),
        decks,
        &source,
        &request.expected_revision,
        checked,
        changed,
    )?
    .evaluate_assertions();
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
        layout_oracle(request, working_sessions(), shown_decks(), || {
            crate::headless::chromium::resolve(true)
        })
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Render and pair the slide's lines from the shown revision (`shown`),
/// then release the sessions before the
/// browser runs, so its bounded wait never delays an apply or undo. `probe`
/// resolves the browser only once the request passed its checks and the
/// slide has lines to compare.
fn layout_oracle(
    request: SlidesLayoutOracleRequest,
    sessions: &Mutex<WorkingSessions>,
    decks: &Mutex<ShownDecks>,
    probe: impl FnOnce() -> ChromiumStatus,
) -> Result<SlidesOracleReport, String> {
    let source = path(&request.path)?;
    let changed = "Presentation changed outside GlassWork; reload before checking its layout";
    let checked = check(&source, &request.expected_revision, decks)?.ok_or(changed)?;
    let held = sessions
        .try_lock()
        .ok()
        .filter(|held| held.held(&source, &request.expected_revision).is_some());
    let input = glass_slides_oracle::prepare(
        &*shown(
            held.as_deref(),
            decks,
            &source,
            &request.expected_revision,
            checked,
            changed,
        )?,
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
        export_pdf(request, working_sessions(), shown_decks(), &PinnedChromium)
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Export the shown revision (`shown`). A working version's document is
/// copied so the sessions are released before the browser runs: printing
/// never delays an apply or undo.
fn export_pdf(
    request: SlidesExportPdfRequest,
    sessions: &Mutex<WorkingSessions>,
    decks: &Mutex<ShownDecks>,
    browser: &dyn PdfBrowser,
) -> Result<SlidesPdfExport, String> {
    let source = path(&request.path)?;
    let changed = "Presentation changed outside GlassWork; reload before exporting";
    let checked = check(&source, &request.expected_revision, decks)?.ok_or(changed)?;
    let held = sessions
        .try_lock()
        .ok()
        .filter(|held| held.held(&source, &request.expected_revision).is_some());
    let document = shown(
        held.as_deref(),
        decks,
        &source,
        &request.expected_revision,
        checked,
        changed,
    )?
    .into_shared();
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
    tauri::async_runtime::spawn_blocking(move || file_status(request, shown_decks()))
        .await
        .map_err(|error| error.to_string())?
}

/// Whether the file is still the revision the caller shows, asked each time
/// the window gets focus: answered from its size and modified time while
/// they are those it was last hashed with, as `glass_docx`'s is.
fn file_status(
    request: SlidesRevisionRequest,
    decks: &Mutex<ShownDecks>,
) -> Result<String, String> {
    if !PathBuf::from(&request.path).exists() {
        return Ok("missing".to_string());
    }
    let source = path(&request.path)?;
    Ok(
        if check(&source, &request.expected_revision, decks)?.is_some() {
            "unchanged"
        } else {
            "changed"
        }
        .to_string(),
    )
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
    tauri::async_runtime::spawn_blocking(move || apply(request, working_sessions(), shown_decks()))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_slides_insert_image(
    request: SlidesInsertImageRequest,
) -> Result<SlidesApplyResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        insert_image(request, working_sessions(), shown_decks())
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_slides_undo(
    request: SlidesHistoryRequest,
) -> Result<SlidesHistoryResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        step(
            request,
            HistoryStep::Undo,
            working_sessions(),
            shown_decks(),
        )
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
        step(
            request,
            HistoryStep::Redo,
            working_sessions(),
            shown_decks(),
        )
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
/// `decks` learns the working version just written, so the renders that
/// follow need not hash it; the bytes a batch builds on are always read and
/// hashed here.
fn apply(
    request: SlidesApplyRequest,
    sessions: &Mutex<WorkingSessions>,
    decks: &Mutex<ShownDecks>,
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
        let mut stamp = None;
        let receipt = sessions
            .resume(&source, &bytes)?
            .apply_if(&transaction, |written, _| {
                stamp = save_working_version(&source, &bytes, written.source_bytes())
                    .map_err(refused)?;
                Ok(())
            })
            .map_err(|error| error.to_string())?;
        if let Ok(mut decks) = decks.lock() {
            decks.wrote(&source, stamp, &receipt.output_revision);
        }
        (source, receipt)
    } else if request.save == SlidesSaveMode::WorkingVersion {
        let document = SlidesDocument::open(bytes).map_err(|error| error.to_string())?;
        let mut history = WorkingSessions::start(document)?;
        let mut forked = None;
        let receipt = history
            .apply_if(&transaction, |written, _| {
                forked = Some(
                    crate::storage::artifact_versions::write_next_version_with(
                        &source,
                        |staging| stage(staging, written.source_bytes()),
                        |_| Ok(()),
                    )
                    .map_err(refused)?,
                );
                Ok(())
            })
            .map_err(|error| error.to_string())?;
        let (forked, stamp) = forked.ok_or("The batch changed nothing; no file was written")?;
        if let Ok(mut decks) = decks.lock() {
            decks.wrote(&forked, stamp, &receipt.output_revision);
        }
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
    decks: &Mutex<ShownDecks>,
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
        decks,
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
/// changed on disk, or a history released to bound memory. `decks` learns
/// the file it wrote, as in `apply`.
fn step(
    request: SlidesHistoryRequest,
    direction: HistoryStep,
    sessions: &Mutex<WorkingSessions>,
    decks: &Mutex<ShownDecks>,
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
    let stamp = match save_working_version(&source, &bytes, restored) {
        Ok(stamp) => stamp,
        Err(error) => {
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
    };
    if let Ok(mut decks) = decks.lock() {
        decks.wrote(&source, stamp, &moved);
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
                shown_decks(),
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
                shown_decks(),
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
            &Mutex::default(),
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
            &Mutex::default(),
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
        let response =
            insert_image(request(&source, &image_path), &sessions, &Mutex::default()).unwrap();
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
        let second = insert_image(
            request(&response.path, &image_path),
            &sessions,
            &Mutex::default(),
        )
        .unwrap();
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
        let error =
            insert_image(request(&source, &text), &sessions, &Mutex::default()).unwrap_err();
        assert!(error.contains("Choose a PNG or JPEG"), "{error}");
        let disguised = dir.path().join("fake.png");
        std::fs::write(&disguised, "not an image").unwrap();
        let error =
            insert_image(request(&source, &disguised), &sessions, &Mutex::default()).unwrap_err();
        assert!(error.contains("Only PNG and JPEG"), "{error}");
        let huge = dir.path().join("huge.jpg");
        std::fs::File::create(&huge)
            .unwrap()
            .set_len(RESOURCE_LIMITS.max_image_preview_bytes as u64 + 1)
            .unwrap();
        let error =
            insert_image(request(&source, &huge), &sessions, &Mutex::default()).unwrap_err();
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
        let first = apply(request, &sessions, &Mutex::default()).unwrap();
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
            &Mutex::new(ShownDecks::default()),
        )
    }

    /// Whether the reader's document for `path` comes from a held history.
    fn from_history(sessions: &Mutex<WorkingSessions>, path: &str) -> bool {
        let file = bytes(path);
        let held = sessions.lock().unwrap();
        matches!(
            shown(
                Some(&held),
                &Mutex::new(ShownDecks::default()),
                Path::new(path),
                &SlidesRevision::of(&file),
                Checked::Read(file),
                "changed",
            ),
            Ok(Shown::Working(_))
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
        assert!(render(stale, &sessions, &Mutex::new(ShownDecks::default()))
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
            &Mutex::default(),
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
            &Mutex::default(),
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

/// Moving between the slides of an opened presentation: the file is opened
/// once and trusted by its size and modified time, a change on disk still
/// refuses, and what is held stays inside its bounds.
#[cfg(test)]
mod shown_tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    const REPORT: &[u8] = include_bytes!("../../fixtures/slides/report.pptx");
    const CHANGED: &str = "Presentation changed outside GlassWork; reload before rendering";

    /// `bytes` at `name`, last modified `age_secs` ago.
    fn deck(dir: &tempfile::TempDir, name: &str, bytes: &[u8], age_secs: u64) -> String {
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        aged(&path, age_secs);
        path.to_string_lossy().into_owned()
    }

    fn aged(path: &Path, age_secs: u64) {
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(age_secs))
            .unwrap();
    }

    /// REPORT with slide 1 retitled: another revision of the same deck.
    fn retitled(text: &str) -> Vec<u8> {
        let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
        let anchor = document.descriptor().slides[0]
            .shapes
            .iter()
            .find(|shape| shape.editable_text)
            .unwrap()
            .anchor
            .clone();
        let transaction = SlidesTransaction {
            base_revision: document.revision().clone(),
            actor: None,
            edits: vec![SlidesOperation::SetText {
                anchor,
                text: text.into(),
            }],
        };
        document
            .apply(&transaction)
            .unwrap()
            .0
            .source_bytes()
            .to_vec()
    }

    struct Reader {
        sessions: Mutex<WorkingSessions>,
        decks: Mutex<ShownDecks>,
    }

    impl Reader {
        fn new(decks: ShownDecks) -> Self {
            Self {
                sessions: Mutex::new(WorkingSessions::default()),
                decks: Mutex::new(decks),
            }
        }
        fn open(&self, path: &str) -> SlidesDescriptor {
            open(path, &self.sessions, &self.decks).unwrap()
        }
        fn render(
            &self,
            path: &str,
            revision: &SlidesRevision,
            slide_index: usize,
        ) -> Result<SlidesRenderResponse, String> {
            render(
                SlidesRenderRequest {
                    path: path.into(),
                    expected_revision: revision.clone(),
                    slide_index,
                    cached_faces: Vec::new(),
                },
                &self.sessions,
                &self.decks,
            )
        }
        fn status(&self, path: &str, revision: &SlidesRevision) -> String {
            let request = SlidesRevisionRequest {
                path: path.into(),
                expected_revision: revision.clone(),
            };
            file_status(request, &self.decks).unwrap()
        }
        /// Retitle slide 1 of the deck `descriptor` describes, saving into
        /// its working version.
        fn edit(
            &self,
            path: &str,
            descriptor: &SlidesDescriptor,
            text: &str,
        ) -> Result<SlidesApplyResponse, String> {
            let title = descriptor.slides[0]
                .shapes
                .iter()
                .find(|shape| shape.editable_text)
                .unwrap();
            let request = SlidesApplyRequest {
                path: path.into(),
                transaction: SlidesTransaction {
                    base_revision: descriptor.revision.clone(),
                    actor: None,
                    edits: vec![SlidesOperation::SetText {
                        anchor: title.anchor.clone(),
                        text: text.into(),
                    }],
                },
                save: SlidesSaveMode::WorkingVersion,
            };
            apply(request, &self.sessions, &self.decks)
        }
        fn step(
            &self,
            path: &str,
            revision: &SlidesRevision,
            direction: HistoryStep,
        ) -> Result<SlidesHistoryResponse, String> {
            let request = SlidesHistoryRequest {
                path: path.into(),
                expected_revision: revision.clone(),
            };
            step(request, direction, &self.sessions, &self.decks)
        }
        /// (files hashed, documents opened) for reading so far.
        fn counts(&self) -> (usize, usize) {
            self.decks.lock().unwrap().counts()
        }
    }

    /// Opening reads, hashes and opens the file once. Ten slide changes, the
    /// deck's checks and a focus then do none of the three, and each slide
    /// is the one a fresh open of the file draws.
    #[test]
    fn ten_slide_changes_of_an_unedited_deck_open_its_file_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = deck(&dir, "board.pptx", REPORT, 60);
        let reader = Reader::new(ShownDecks::default());
        let descriptor = reader.open(&path);
        assert_eq!(reader.counts(), (1, 1));
        let fresh = SlidesDocument::open(REPORT.to_vec()).unwrap();
        let slides = descriptor.slides.len();
        assert!(slides > 1);
        for change in 1..=10 {
            let slide = change % slides;
            let shown = reader.render(&path, &descriptor.revision, slide).unwrap();
            let reopened = fresh
                .render_with(slide, SlideFaceEmbedding::Referenced)
                .unwrap();
            assert_eq!(shown.render.svg, reopened.svg, "slide {slide}");
        }
        let request = SlidesRevisionRequest {
            path: path.clone(),
            expected_revision: descriptor.revision.clone(),
        };
        check_assertions(request, &reader.sessions, &reader.decks).unwrap();
        assert_eq!(reader.status(&path, &descriptor.revision), "unchanged");
        assert_eq!(
            reader.counts(),
            (1, 1),
            "a slide change hashed or reopened the file"
        );
    }

    /// A file another program saved over is refused on the next slide
    /// change with the message a full hash gives, and its status is
    /// `changed`: by a newer modified time, by another size under the old
    /// time, and when it was saved too recently to be trusted by its stamp.
    #[test]
    fn a_file_changed_on_disk_refuses_the_next_slide_change() {
        let dir = tempfile::tempdir().unwrap();
        let path = deck(&dir, "board.pptx", REPORT, 60);
        let reader = Reader::new(ShownDecks::default());
        let revision = reader.open(&path).revision;
        reader.render(&path, &revision, 1).unwrap();

        // Saved over just now.
        let theirs = retitled("Saved by another program");
        std::fs::write(&path, &theirs).unwrap();
        assert_eq!(reader.render(&path, &revision, 0).unwrap_err(), CHANGED);
        assert_eq!(reader.status(&path, &revision), "changed");
        // The reader reloads: their revision renders, ours stays refused.
        let reloaded = reader.open(&path).revision;
        assert_eq!(reloaded, SlidesRevision::of(&theirs));
        reader.render(&path, &reloaded, 0).unwrap();
        assert_eq!(reader.render(&path, &revision, 0).unwrap_err(), CHANGED);

        // Another size under a modified time put back to the old one.
        let other = deck(&dir, "other.pptx", REPORT, 60);
        let modified = std::fs::metadata(&other).unwrap().modified().unwrap();
        let revision = reader.open(&other).revision;
        reader.render(&other, &revision, 1).unwrap();
        assert_ne!(theirs.len(), REPORT.len());
        std::fs::write(&other, &theirs).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&other)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        assert_eq!(reader.render(&other, &revision, 0).unwrap_err(), CHANGED);

        // A file saved a moment ago is hashed on every read, so a second
        // save in the same clock tick cannot pass as the first.
        let recent = deck(&dir, "recent.pptx", REPORT, 0);
        let revision = reader.open(&recent).revision;
        let (hashed, opened) = reader.counts();
        reader.render(&recent, &revision, 1).unwrap();
        reader.render(&recent, &revision, 0).unwrap();
        assert_eq!(reader.counts(), (hashed + 2, opened));
    }

    /// Three decks shown in turn: no more than the bounds allow are held,
    /// the least recently shown goes first, and a deck that was let go
    /// still renders, reopened from its file.
    #[test]
    fn three_decks_stay_inside_the_document_and_byte_bounds() {
        assert_eq!((shown::MAX_SHOWN, shown::MAX_SHOWN_BYTES), (2, 256 << 20));
        // Two decks at the engine's source ceiling fit the byte bound.
        const { assert!(2 * crate::glass_slides::MAX_SOURCE_BYTES <= shown::MAX_SHOWN_BYTES) };
        let dir = tempfile::tempdir().unwrap();
        let paths: Vec<String> = ["a.pptx", "b.pptx", "c.pptx"]
            .iter()
            .map(|name| deck(&dir, name, REPORT, 60))
            .collect();
        let held = |reader: &Reader| -> Vec<String> {
            let decks = reader.decks.lock().unwrap();
            assert!(decks.held_bytes() <= 5 * REPORT.len() / 2);
            decks
                .held()
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect()
        };

        // Room for two documents.
        let reader = Reader::new(ShownDecks::new(2, usize::MAX));
        let revision = reader.open(&paths[0]).revision;
        reader.open(&paths[1]);
        // Showing the first again makes the second the least recently used.
        reader.render(&paths[0], &revision, 1).unwrap();
        reader.open(&paths[2]);
        assert_eq!(held(&reader), [paths[0].clone(), paths[2].clone()]);
        let (_, opened) = reader.counts();
        reader.render(&paths[1], &revision, 1).unwrap();
        assert_eq!(reader.counts().1, opened + 1, "the released deck reopens");
        assert_eq!(held(&reader), [paths[2].clone(), paths[1].clone()]);

        // Room for the bytes of two and a half: the byte bound alone holds
        // two of three, then one once the bound is one and a half.
        for (budget, kept) in [(5 * REPORT.len() / 2, 2), (3 * REPORT.len() / 2, 1)] {
            let reader = Reader::new(ShownDecks::new(usize::MAX, budget));
            for path in &paths {
                reader.open(path);
                assert!(reader.decks.lock().unwrap().held_bytes() <= budget);
            }
            assert_eq!(held(&reader), paths[3 - kept..]);
        }

        // A deck larger than the whole bound is shown and not held.
        let reader = Reader::new(ShownDecks::new(2, REPORT.len() - 1));
        let revision = reader.open(&paths[0]).revision;
        assert!(held(&reader).is_empty());
        reader.render(&paths[0], &revision, 1).unwrap();
        assert!(held(&reader).is_empty());
    }

    /// A working version keeps rendering from its undo history, apart from
    /// the held documents: forking one neither holds it twice nor lets go
    /// of the deck it was forked from.
    #[test]
    fn a_working_version_is_held_by_its_history_alone() {
        let dir = tempfile::tempdir().unwrap();
        let source = deck(&dir, "board.pptx", REPORT, 60);
        let reader = Reader::new(ShownDecks::default());
        let descriptor = reader.open(&source);
        let fork = reader.edit(&source, &descriptor, "Edited").unwrap().path;
        let forked = reader.open(&fork);
        reader.render(&fork, &forked.revision, 0).unwrap();
        let decks = reader.decks.lock().unwrap();
        assert_eq!(decks.held(), [Path::new(&source)]);
        assert_eq!(decks.counts().1, 1);
        drop(decks);

        // A render while an apply holds the sessions opens the file and
        // holds it; the next one that finds the history lets it go.
        let busy = reader.sessions.lock().unwrap();
        reader.render(&fork, &forked.revision, 0).unwrap();
        drop(busy);
        assert_eq!(reader.decks.lock().unwrap().held().len(), 2);
        reader.render(&fork, &forked.revision, 1).unwrap();
        let decks = reader.decks.lock().unwrap();
        assert_eq!(decks.held(), [Path::new(&source)]);
    }

    /// The reader's own flow: a batch, the reopen that follows it, then
    /// slide changes, all within moments of the write. No slide change
    /// hashes or opens the file, after a fork, a batch saved in place, an
    /// undo or a redo, and each draws what a fresh open of the file draws.
    #[test]
    fn ten_slide_changes_right_after_an_apply_hash_the_file_zero_times() {
        let dir = tempfile::tempdir().unwrap();
        let source = deck(&dir, "board.pptx", REPORT, 60);
        let reader = Reader::new(ShownDecks::default());
        let ten_changes = |path: &str, revision: &SlidesRevision| {
            let bytes = std::fs::read(path).unwrap();
            assert_eq!(revision, &SlidesRevision::of(&bytes));
            let fresh = SlidesDocument::open(bytes).unwrap();
            let slides = fresh.descriptor().slides.len();
            let before = reader.counts();
            for change in 0..10 {
                let slide = change % slides;
                let shown = reader.render(path, revision, slide).unwrap();
                let reopened = fresh
                    .render_with(slide, SlideFaceEmbedding::Referenced)
                    .unwrap();
                assert_eq!(shown.render.svg, reopened.svg, "slide {slide}");
            }
            assert_eq!(reader.status(path, revision), "unchanged");
            assert_eq!(reader.counts(), before, "a slide change read the file");
        };

        let forked = reader
            .edit(&source, &reader.open(&source), "First")
            .unwrap();
        let fork = forked.path;
        assert!(!forked.saved_in_place);
        ten_changes(&fork, &forked.receipt.output_revision);
        // Reopening hashes the file once and keeps the trust.
        let descriptor = reader.open(&fork);
        ten_changes(&fork, &descriptor.revision);

        let second = reader.edit(&fork, &descriptor, "Second").unwrap();
        assert!(second.saved_in_place);
        let second = second.receipt.output_revision;
        ten_changes(&fork, &second);
        let undone = reader.step(&fork, &second, HistoryStep::Undo).unwrap();
        assert_eq!(undone.revision, descriptor.revision);
        ten_changes(&fork, &undone.revision);
        let redone = reader
            .step(&fork, &undone.revision, HistoryStep::Redo)
            .unwrap();
        assert_eq!(redone.revision, second);
        ten_changes(&fork, &redone.revision);
    }

    /// Another program saves over a working version moments after this
    /// process wrote it: the next slide change refuses, whether the save
    /// changed the file's size or only its modified time.
    #[test]
    fn a_working_version_saved_over_by_another_program_refuses_the_next_slide_change() {
        let dir = tempfile::tempdir().unwrap();
        let source = deck(&dir, "board.pptx", REPORT, 60);
        let reader = Reader::new(ShownDecks::default());
        let original = reader.open(&source);
        let save = |path: &str, bytes: &[u8], modified: SystemTime| {
            std::fs::write(path, bytes).unwrap();
            let file = std::fs::File::options().write(true).open(path).unwrap();
            file.set_modified(modified).unwrap();
        };
        let written = |path: &str| std::fs::metadata(path).unwrap().modified().unwrap();
        // Another size under our modified time, on a version just written.
        let forked = reader.edit(&source, &original, "Ours").unwrap();
        let (fork, revision) = (forked.path, forked.receipt.output_revision);
        reader.render(&fork, &revision, 1).unwrap();
        let theirs = retitled("Saved by another program");
        assert_ne!(std::fs::metadata(&fork).unwrap().len(), theirs.len() as u64);
        save(&fork, &theirs, written(&fork));
        assert_eq!(reader.render(&fork, &revision, 0).unwrap_err(), CHANGED);
        assert_eq!(reader.status(&fork, &revision), "changed");

        // The same size, 20 ms after our write, on another.
        let forked = reader.edit(&source, &original, "Ours again").unwrap();
        let (fork, revision) = (forked.path, forked.receipt.output_revision);
        reader.render(&fork, &revision, 1).unwrap();
        let ours = std::fs::read(&fork).unwrap();
        let mut same_size = ours.clone();
        *same_size.last_mut().unwrap() ^= 1;
        save(
            &fork,
            &same_size,
            written(&fork) + Duration::from_millis(20),
        );
        assert_eq!(reader.render(&fork, &revision, 0).unwrap_err(), CHANGED);
        assert_eq!(reader.status(&fork, &revision), "changed");

        // A file this process did not just write is never trusted that
        // early, not even ours put back by another program.
        save(&fork, &ours, SystemTime::now());
        let (hashed, _) = reader.counts();
        reader.render(&fork, &revision, 0).unwrap();
        reader.render(&fork, &revision, 1).unwrap();
        assert_eq!(reader.counts().0, hashed + 2);

        // And long after the write.
        save(
            &fork,
            &same_size,
            SystemTime::now() - Duration::from_secs(60),
        );
        assert_eq!(reader.render(&fork, &revision, 0).unwrap_err(), CHANGED);
    }

    /// Apply, undo and redo hash the file however much a read trusts it:
    /// they refuse a change that keeps the size and modified time of the
    /// file this process wrote, and write nothing.
    #[test]
    fn apply_undo_and_redo_never_trust_the_stamp_of_a_working_version() {
        let dir = tempfile::tempdir().unwrap();
        let source = deck(&dir, "board.pptx", REPORT, 60);
        let reader = Reader::new(ShownDecks::default());
        let forked = reader
            .edit(&source, &reader.open(&source), "First")
            .unwrap();
        let fork = forked.path;
        let first = reader.open(&fork);
        let second = reader.edit(&fork, &first, "Second").unwrap();
        // One batch to undo and one to redo.
        reader
            .step(&fork, &second.receipt.output_revision, HistoryStep::Undo)
            .unwrap();
        let ours = std::fs::read(&fork).unwrap();
        let modified = std::fs::metadata(&fork).unwrap().modified().unwrap();
        let mut theirs = ours.clone();
        *theirs.last_mut().unwrap() ^= 1;
        let save = |bytes: &[u8]| {
            std::fs::write(&fork, bytes).unwrap();
            let file = std::fs::File::options().write(true).open(&fork).unwrap();
            file.set_modified(modified).unwrap();
        };
        save(&theirs);
        assert_eq!(reader.status(&fork, &first.revision), "unchanged");

        for direction in [HistoryStep::Undo, HistoryStep::Redo] {
            let error = reader.step(&fork, &first.revision, direction).unwrap_err();
            assert!(error.contains("changed outside GlassWork"), "{error}");
        }
        let error = reader.edit(&fork, &first, "Third").unwrap_err();
        assert!(error.contains("changed outside GlassWork"), "{error}");
        assert_eq!(std::fs::read(&fork).unwrap(), theirs);

        // Ours back in place, both still work.
        save(&ours);
        let redone = reader
            .step(&fork, &first.revision, HistoryStep::Redo)
            .unwrap();
        assert_eq!(redone.revision, second.receipt.output_revision);
        reader
            .step(&fork, &redone.revision, HistoryStep::Undo)
            .unwrap();
        assert_eq!(std::fs::read(&fork).unwrap(), ours);
    }
}

#[cfg(test)]
mod perf {
    //! What the slides commands cost end to end. Open and apply read and
    //! open the file; a render of the opened file uses the document `shown`
    //! holds, and file_status its size and modified time, once the file has
    //! been left alone for two seconds (these decks are written just before
    //! they are timed, so `record_command_costs` times the hashing path; see
    //! `record_slide_change_costs`). A render of a working version whose
    //! history is held (`render_working_version_command_ms`) renders from that
    //! history and, right after the apply that wrote it, trusts its stamp.
    //! Every response crosses IPC as JSON. A render's payload is timed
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

    /// A deck of `slides` slides, each under one noise JPEG of about
    /// `photo_bytes`: what a photo deck costs to read, hash and open.
    fn photo_deck(slides: usize, photo_bytes: usize) -> Vec<u8> {
        // JPEG keeps about 1.86 bytes per pixel of noise at this quality.
        let side = (photo_bytes as f64 / 1.86).sqrt() as u32;
        let mut document = SlidesDocument::open(created(slides)).unwrap();
        let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
        for index in 0..slides {
            let pixels = image::RgbImage::from_fn(side, side, |_, _| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                image::Rgb([seed as u8, (seed >> 8) as u8, (seed >> 16) as u8])
            });
            let mut bytes = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 90)
                .encode_image(&pixels)
                .unwrap();
            let transaction = SlidesTransaction {
                base_revision: document.revision().clone(),
                actor: None,
                edits: vec![SlidesOperation::InsertImage {
                    part: document.descriptor().slides[index].part.clone(),
                    rect: None,
                    image: crate::glass_slides::SlidesImageSpec {
                        bytes,
                        alt_text: format!("Photo {}", index + 1),
                    },
                }],
            };
            document = document.apply(&transaction).unwrap().0;
        }
        document.source_bytes().to_vec()
    }

    /// What moving between the slides of an opened deck costs, unedited and
    /// then as a working version right after an apply and 3 seconds later:
    /// each sample renders the next slide, as a thumbnail click does, and
    /// one focus asks for the file's status. `GLASSSLIDES_PHOTO_DECK`
    /// names a real deck to time beside the generated ones.
    #[test]
    #[ignore = "records slide-change costs; run it in release with --ignored --nocapture"]
    fn record_slide_change_costs() {
        let dir = tempfile::tempdir().unwrap();
        let report = std::fs::read(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/slides/report.pptx"),
        )
        .unwrap();
        let mut decks = vec![
            ("report".to_string(), report),
            ("photos-25mb".to_string(), photo_deck(10, 2_500_000)),
        ];
        if let Ok(real) = std::env::var("GLASSSLIDES_PHOTO_DECK") {
            decks.push((real.clone(), std::fs::read(real).unwrap()));
        }
        for (label, bytes) in decks {
            let path = dir.path().join("deck.pptx");
            std::fs::write(&path, &bytes).unwrap();
            // A deck saved a minute ago, as an opened one usually is.
            std::fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(60))
                .unwrap();
            let path = path.to_string_lossy().into_owned();
            let descriptor =
                block_on(glass_slides_open(SlidesPathRequest { path: path.clone() })).unwrap();
            let revision = descriptor.revision.clone();
            let render = |slide_index: usize, cached_faces: &[String]| {
                block_on(glass_slides_render(SlidesRenderRequest {
                    path: path.clone(),
                    expected_revision: revision.clone(),
                    slide_index,
                    cached_faces: cached_faces.to_vec(),
                }))
                .unwrap()
            };
            let first = Instant::now();
            let faces = render(0, &[]).render.faces;
            let first_ms = first.elapsed().as_secs_f64() * 1000.0;
            let mut slide = 0;
            let change = millis(|| {
                slide = (slide + 1) % descriptor.slides.len();
                render(slide, &faces)
            });
            let line = json!({
                "deck": label,
                "slides": descriptor.slides.len(),
                "source_bytes": bytes.len(),
                "first_render_command_ms": first_ms,
                "slide_change_command_ms": change,
                "slide_change_payload_bytes": serde_json::to_vec(&render(1, &faces)).unwrap().len(),
                "file_status_command_ms": millis(|| {
                    block_on(glass_slides_file_status(SlidesRevisionRequest {
                        path: path.clone(),
                        expected_revision: revision.clone(),
                    }))
                    .unwrap()
                }),
            });
            println!("GLASSSLIDES_SLIDE_CHANGE_COST {line}");

            // The same deck as a working version: one batch, then slide
            // changes at once, and again when the file has settled.
            let title = descriptor.slides[0]
                .shapes
                .iter()
                .find(|shape| shape.editable_text)
                .expect("slide 1 has text to edit");
            let applying = Instant::now();
            let applied = block_on(glass_slides_apply(SlidesApplyRequest {
                path: path.clone(),
                transaction: SlidesTransaction {
                    base_revision: revision.clone(),
                    actor: None,
                    edits: vec![SlidesOperation::SetText {
                        anchor: title.anchor.clone(),
                        text: "Retitled".into(),
                    }],
                },
                save: SlidesSaveMode::WorkingVersion,
            }))
            .unwrap();
            let apply_ms = applying.elapsed().as_secs_f64() * 1000.0;
            let mut slide = 0;
            let mut change = || {
                slide = (slide + 1) % descriptor.slides.len();
                block_on(glass_slides_render(SlidesRenderRequest {
                    path: applied.path.clone(),
                    expected_revision: applied.receipt.output_revision.clone(),
                    slide_index: slide,
                    cached_faces: faces.clone(),
                }))
                .unwrap()
            };
            let after_apply = Instant::now();
            let at_once = millis(&mut change);
            let at_once_window = after_apply.elapsed();
            std::thread::sleep(std::time::Duration::from_secs(3));
            let first = Instant::now();
            change();
            let settled_first_ms = first.elapsed().as_secs_f64() * 1000.0;
            let line = json!({
                "deck": label,
                "apply_command_ms": apply_ms,
                "slide_change_right_after_apply_ms": at_once,
                "right_after_apply_window_ms": at_once_window.as_secs_f64() * 1000.0,
                "first_slide_change_3s_later_ms": settled_first_ms,
                "slide_change_3s_later_ms": millis(&mut change),
            });
            println!("GLASSSLIDES_WORKING_VERSION_COST {line}");
        }
    }

    /// The bounds `shown_tests` proves with small decks, at their real
    /// size: three decks near 100 MB opened in turn leave two held, within
    /// 256 MiB, and the first still renders, reopened.
    #[test]
    #[ignore = "opens three decks near 100 MB; run it in release with --ignored --nocapture"]
    fn three_large_decks_stay_inside_the_real_bounds() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = photo_deck(14, 7_000_000);
        let sessions = Mutex::new(WorkingSessions::default());
        let decks = Mutex::new(ShownDecks::default());
        let mut revision = None;
        for name in ["a.pptx", "b.pptx", "c.pptx"] {
            let path = dir.path().join(name);
            std::fs::write(&path, &bytes).unwrap();
            revision = Some(
                open(&path.to_string_lossy(), &sessions, &decks)
                    .unwrap()
                    .revision,
            );
            let decks = decks.lock().unwrap();
            println!(
                "GLASSSLIDES_SHOWN_DECKS {}",
                json!({ "opened": name, "deck_bytes": bytes.len(), "held": decks.held().len(), "held_bytes": decks.held_bytes() })
            );
            assert!(decks.held().len() <= shown::MAX_SHOWN);
            assert!(decks.held_bytes() <= shown::MAX_SHOWN_BYTES);
        }
        let expected = (shown::MAX_SHOWN_BYTES / bytes.len()).min(shown::MAX_SHOWN);
        assert_eq!(decks.lock().unwrap().held().len(), expected);
        let request = SlidesRenderRequest {
            path: dir.path().join("a.pptx").to_string_lossy().into_owned(),
            expected_revision: revision.unwrap(),
            slide_index: 1,
            cached_faces: Vec::new(),
        };
        render(request, &sessions, &decks).unwrap();
        let decks = decks.lock().unwrap();
        assert!(decks.held().len() <= shown::MAX_SHOWN);
        assert!(decks.held_bytes() <= shown::MAX_SHOWN_BYTES);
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
        let open = |path: &Path| {
            open(
                &path.to_string_lossy(),
                &Mutex::new(WorkingSessions::default()),
                &Mutex::new(ShownDecks::default()),
            )
        };
        let refusal = open(&gone).unwrap_err();
        assert_eq!(refusal, SlidesOpenError::Missing);
        assert_eq!(
            serde_json::to_value(&refusal).unwrap(),
            serde_json::json!({ "kind": "missing" })
        );

        let broken = dir.path().join("board.pptx");
        std::fs::write(&broken, b"not a zip").unwrap();
        let refusal = serde_json::to_value(open(&broken).unwrap_err()).unwrap();
        assert_eq!(refusal["kind"], "failed");
        assert!(!refusal["message"].as_str().unwrap().is_empty());
    }
}
