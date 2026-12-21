use crate::glass_pdf::{
    AnnotationInfo, FormFieldInfo, PdfAnchor, PdfDescriptor, PdfDocument, PdfEditReceipt,
    PdfEditSession, PdfError, PdfErrorKind, PdfFileRevision, PdfFileStatus, PdfPageContent,
    PdfPassword, PdfResolvedAnchor, PdfRevision, PdfSearchHit, PdfSessionLimits, PdfTransaction,
};
use crate::pdf_handles::{
    registry, PdfHandleError, PdfHandleTarget, RESIDENT_BUDGET_BYTES, RESIDENT_COST_MULTIPLIER,
    RESIDENT_FILE_LIMIT_BYTES,
};
use crate::storage::artifact_versions::write_next_version;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tauri::AppHandle;

/// `password` is the reader's prompt answer, sent only after an open
/// answered `password_required`. `glass_pdf_open` wraps it in a
/// zeroed-on-drop `PdfPassword` before anything else runs; no `Clone`, and
/// a `Debug` that never prints it, so no log or trace can carry it.
#[derive(Deserialize)]
pub struct GlassPdfOpenRequest {
    pub path: String,
    #[serde(default)]
    pub password: Option<String>,
}

impl std::fmt::Debug for GlassPdfOpenRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GlassPdfOpenRequest")
            .field("path", &self.path)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct GlassPdfRenderPageRequest {
    pub pdf_id: String,
    pub page_number: usize,
    pub target_width_px: u32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GlassPdfPageContentRequest {
    pub pdf_id: String,
    pub page_number: usize,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GlassPdfSearchRequest {
    pub pdf_id: String,
    pub query: String,
    #[serde(default = "default_search_limit")]
    pub max_results: usize,
}

fn default_search_limit() -> usize {
    200
}

#[derive(Debug, Clone, Deserialize)]
pub struct GlassPdfFileStatusRequest {
    pub path: String,
    pub expected_revision: PdfFileRevision,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GlassPdfResolveAnchorRequest {
    pub pdf_id: String,
    pub anchor: PdfAnchor,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GlassPdfCloseRequest {
    pub pdf_id: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GlassPdfOpenExternalRequest {
    pub path: String,
    pub app: PdfExternalApp,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PdfExternalApp {
    Preferred,
    Default,
}

#[derive(Debug, Clone, Serialize)]
pub struct GlassPdfOpenExternalResponse {
    pub app: PdfExternalApp,
}

#[derive(Debug, Clone, Serialize)]
pub struct GlassPdfOpenResponse {
    /// Names exactly this revision of the file in `pdf_handles`; every
    /// page, content, search and anchor call carries it instead of a path.
    pub pdf_id: String,
    #[serde(flatten)]
    pub descriptor: PdfDescriptor,
    pub preferred_external_app: Option<String>,
    /// What undo and redo can reach from exactly this revision.
    pub history: PdfEditHistory,
}

fn worker_failed(what: &str, error: impl std::fmt::Display) -> PdfHandleError {
    PdfHandleError::failed(format!("GlassPDF {what} worker failed: {error}"))
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_pdf_open(
    request: GlassPdfOpenRequest,
) -> Result<GlassPdfOpenResponse, PdfHandleError> {
    // From here on the password is a `PdfPassword`: zeroed when it drops,
    // printed as `***`, and refused (without repeating it) if PDFium's C
    // string could not carry it.
    let GlassPdfOpenRequest { path, password } = request;
    let password = password.map(PdfPassword::new).transpose()?;
    tauri::async_runtime::spawn_blocking(move || open_document(&path, password))
        .await
        .map_err(|error| worker_failed("open", error))?
}

fn open_document(
    path: &str,
    password: Option<PdfPassword>,
) -> Result<GlassPdfOpenResponse, PdfHandleError> {
    let path = source_path(path)?;
    let (pdf_id, descriptor) = registry().open(&path, password)?;
    let history = WORKING.lock().history(&path, &descriptor.revision);
    Ok(GlassPdfOpenResponse {
        pdf_id,
        descriptor,
        preferred_external_app: acrobat_command().map(|_| "Adobe Acrobat".to_string()),
        history,
    })
}

/// Returns the encoded raster bytes directly rather than a JSON string. A page
/// at 2x device pixel ratio is around a megabyte; base64 inside JSON inflates
/// that by a third and makes both sides escape and parse it for nothing. The
/// reader types the bytes from its own constant — see `glass_pdf`.
#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_pdf_render_page(
    request: GlassPdfRenderPageRequest,
) -> Result<tauri::ipc::Response, PdfHandleError> {
    let bytes = tauri::async_runtime::spawn_blocking(move || {
        registry().render_page(
            &request.pdf_id,
            request.page_number,
            request.target_width_px,
        )
    })
    .await
    .map_err(|error| worker_failed("render", error))??;
    Ok(tauri::ipc::Response::new(bytes))
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_pdf_page_content(
    request: GlassPdfPageContentRequest,
) -> Result<PdfPageContent, PdfHandleError> {
    tauri::async_runtime::spawn_blocking(move || {
        registry().page_content(&request.pdf_id, request.page_number)
    })
    .await
    .map_err(|error| worker_failed("content", error))?
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_pdf_search(
    request: GlassPdfSearchRequest,
) -> Result<Vec<PdfSearchHit>, PdfHandleError> {
    tauri::async_runtime::spawn_blocking(move || {
        registry().search(&request.pdf_id, &request.query, request.max_results)
    })
    .await
    .map_err(|error| worker_failed("search", error))?
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_pdf_file_status(
    request: GlassPdfFileStatusRequest,
) -> Result<PdfFileStatus, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::glass_pdf::file_status(&request.path, &request.expected_revision)
            .map_err(String::from)
    })
    .await
    .map_err(|error| format!("GlassPDF status worker failed: {error}"))?
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_pdf_resolve_anchor(
    request: GlassPdfResolveAnchorRequest,
) -> Result<PdfResolvedAnchor, PdfHandleError> {
    tauri::async_runtime::spawn_blocking(move || {
        registry().resolve_anchor(&request.pdf_id, &request.anchor)
    })
    .await
    .map_err(|error| worker_failed("anchor", error))?
}

/// Fire-and-forget from the reader's cleanup. Idempotent: closing an id
/// twice, or one the registry already evicted, is not an error.
#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_pdf_close(request: GlassPdfCloseRequest) -> Result<(), PdfHandleError> {
    tauri::async_runtime::spawn_blocking(move || registry().close(&request.pdf_id))
        .await
        .map_err(|error| worker_failed("close", error))
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_pdf_open_external(
    app_handle: AppHandle,
    request: GlassPdfOpenExternalRequest,
) -> Result<GlassPdfOpenExternalResponse, String> {
    match request.app {
        PdfExternalApp::Preferred => open_in_acrobat(&pdf_path(&request.path)?)?,
        PdfExternalApp::Default => crate::artifact_export::open(app_handle, request.path.clone())?,
    }
    Ok(GlassPdfOpenExternalResponse { app: request.app })
}

fn pdf_path(path: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(path.trim());
    if !path.is_file()
        || !path
            .extension()
            .and_then(|value| value.to_str())
            .is_some_and(|value| value.eq_ignore_ascii_case("pdf"))
    {
        return Err(format!("PDF file does not exist: {}", path.display()));
    }
    Ok(path)
}

/// The reader's open. A path that is not on disk is `missing`, the kind the
/// reader answers with its earlier-version recovery; anything else
/// `pdf_path` refuses stays `failed` with its message.
fn source_path(path: &str) -> Result<PathBuf, PdfHandleError> {
    if matches!(Path::new(path.trim()).try_exists(), Ok(false)) {
        return Err(PdfHandleError::Missing);
    }
    pdf_path(path).map_err(PdfHandleError::failed)
}

fn open_in_acrobat(path: &Path) -> Result<(), String> {
    let (program, prefix_args) = acrobat_command().ok_or_else(|| {
        "Adobe Acrobat is not installed; use the default application instead.".to_string()
    })?;
    std::process::Command::new(program)
        .args(prefix_args)
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("Could not open PDF in Adobe Acrobat: {error}"))
}

/// Probed once per process. Every reader open, reload and version switch
/// used to spawn `open -Ra "Adobe Acrobat"` — a Launch Services query — to
/// answer a question whose answer does not change while the app runs.
fn acrobat_command() -> Option<&'static (String, Vec<String>)> {
    static ACROBAT: Lazy<Option<(String, Vec<String>)>> = Lazy::new(probe_acrobat_command);
    ACROBAT.as_ref()
}

#[cfg(target_os = "macos")]
fn probe_acrobat_command() -> Option<(String, Vec<String>)> {
    let installed = std::process::Command::new("open")
        .args(["-Ra", "Adobe Acrobat"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .ok()?
        .success();
    installed.then(|| {
        (
            "open".to_string(),
            vec!["-a".to_string(), "Adobe Acrobat".to_string()],
        )
    })
}

#[cfg(target_os = "windows")]
fn probe_acrobat_command() -> Option<(String, Vec<String>)> {
    let roots = [
        std::env::var_os("ProgramFiles"),
        std::env::var_os("ProgramFiles(x86)"),
    ];
    let relative = [
        Path::new("Adobe/Acrobat DC/Acrobat/Acrobat.exe"),
        Path::new("Adobe/Acrobat Reader DC/Reader/AcroRd32.exe"),
    ];
    roots
        .into_iter()
        .flatten()
        .flat_map(|root| {
            relative
                .iter()
                .map(move |suffix| Path::new(&root).join(suffix))
        })
        .find(|candidate| candidate.is_file())
        .map(|candidate| (candidate.to_string_lossy().into_owned(), Vec::new()))
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn probe_acrobat_command() -> Option<(String, Vec<String>)> {
    None
}

// ---------------------------------------------------------------------------
// Reader editing: human edits through the same operation core as the agent.
// ---------------------------------------------------------------------------

/// The reader's editing facade. The transaction is the same `PdfTransaction`
/// the agent's `apply_pdf_edits` compiles to, so a human edit and an agent
/// edit are provably the same operation: one vocabulary, two callers.
#[derive(Debug, Clone, Deserialize)]
pub struct GlassPdfApplyEditsRequest {
    /// The `pdf_id` from `glass_pdf_open`. The edit binds to the exact
    /// revision the reader has open; the transaction's `base_revision`
    /// refuses a file that changed underneath.
    pub pdf_id: String,
    pub transaction: PdfTransaction,
    /// Who the edit is attributed to. Stamped into the transaction by the
    /// host; empty falls back to the OS login name — never "You", never
    /// "GlassWork" — so a human's edit stays distinguishable from the
    /// agent's in the ledger.
    #[serde(default)]
    pub actor: String,
    #[serde(default)]
    pub save: PdfSaveMode,
}

/// Where a verified reader edit lands. Neither mode ever writes a file this
/// process did not create: the document the user opened stays as the undo.
#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PdfSaveMode {
    /// Every edit is its own `_vNN` sibling.
    #[default]
    NewVersion,
    /// A live editing session, autosaved the way an online editor does it:
    /// the first edit forks the next `_vNN`, and later edits to that fork
    /// are saved into it.
    WorkingVersion,
}

#[derive(Debug, Clone, Serialize)]
pub struct GlassPdfApplyEditsResponse {
    /// The file the verified bytes were written to: a new `_vNN` sibling,
    /// or the working version saved in place. `None` when verification
    /// failed and nothing was written.
    pub output_path: Option<String>,
    /// True when `output_path` is the working version this session forked
    /// earlier, overwritten rather than created.
    pub saved_in_place: bool,
    pub revision: Option<PdfFileRevision>,
    /// The transaction as applied — actor stamped by the host — so the
    /// ledger records what ran, not what was sent.
    pub transaction: PdfTransaction,
    pub receipt: PdfEditReceipt,
    pub actor: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GlassPdfFormFieldsRequest {
    pub pdf_id: String,
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_pdf_apply_edits(
    request: GlassPdfApplyEditsRequest,
) -> Result<GlassPdfApplyEditsResponse, PdfHandleError> {
    tauri::async_runtime::spawn_blocking(move || {
        let target = registry().resolve(&request.pdf_id)?;
        apply_edits(&target, request.transaction, &request.actor, request.save)
    })
    .await
    .map_err(|error| worker_failed("apply", error))?
}

/// Form fields for the reader's fill UI: names, kinds, pages, rects and
/// current values, so a human fills the same fields the agent's
/// `inspect_forms` enumerates. Read from a fresh handle so the listing
/// reflects the file, not a cached parse — but only when the file is still
/// the revision the handle was opened on, so the fill UI can never offer
/// fields from a document the rest of the reader is refusing as `changed`.
/// An unlocked handle reads its pinned document, opened from exactly those
/// bytes: GlassWork kept no password to open them again.
#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_pdf_form_fields(
    request: GlassPdfFormFieldsRequest,
) -> Result<Vec<FormFieldInfo>, PdfHandleError> {
    tauri::async_runtime::spawn_blocking(move || form_fields(&registry().resolve(&request.pdf_id)?))
        .await
        .map_err(|error| worker_failed("form_fields", error))?
}

fn form_fields(target: &PdfHandleTarget) -> Result<Vec<FormFieldInfo>, PdfHandleError> {
    let opened = &target.revision;
    let bytes = read_unchanged(&target.path, opened.byte_size, &opened.content_hash)?;
    match &target.unlocked {
        Some(document) => document.form_fields(),
        None => PdfDocument::open(bytes).and_then(|document| document.form_fields()),
    }
    .map_err(PdfHandleError::from)
}

#[derive(Debug, Clone, Deserialize)]
pub struct GlassPdfAnnotationsRequest {
    pub pdf_id: String,
}

/// Every annotation in the document, in page and `/Annots` order, for the
/// reader's comments panel: one call rather than a page-content read per
/// page. Read under `form_fields`' guard, so the list is exactly the
/// revision the handle opened — the revision a delete or update the reader
/// composes from it is bound to, which is what makes a `{page, index}`
/// target safe.
#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_pdf_annotations(
    request: GlassPdfAnnotationsRequest,
) -> Result<Vec<AnnotationInfo>, PdfHandleError> {
    tauri::async_runtime::spawn_blocking(move || annotations(&registry().resolve(&request.pdf_id)?))
        .await
        .map_err(|error| worker_failed("annotations", error))?
}

fn annotations(target: &PdfHandleTarget) -> Result<Vec<AnnotationInfo>, PdfHandleError> {
    let opened = &target.revision;
    let bytes = read_unchanged(&target.path, opened.byte_size, &opened.content_hash)?;
    match &target.unlocked {
        Some(document) => document.annotations(),
        None => PdfDocument::open(bytes).and_then(|document| document.annotations()),
    }
    .map_err(PdfHandleError::from)
}

/// The file's bytes, or the typed refusal the reader already knows how to
/// recover from: `Missing` when the file is gone, `Changed` when it no
/// longer holds the revision the handle was opened on. `resolve` hands back
/// the path without the stat check `read` does for every other command, so
/// the check belongs here rather than nowhere.
fn read_unchanged(
    path: &Path,
    byte_size: u64,
    content_hash: &str,
) -> Result<Vec<u8>, PdfHandleError> {
    let bytes = std::fs::read(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => PdfHandleError::Missing,
        _ => PdfHandleError::failed(format!("Could not read PDF source: {error}")),
    })?;
    if bytes.len() as u64 != byte_size || PdfRevision::of(&bytes).content_hash != content_hash {
        return Err(PdfHandleError::Changed);
    }
    Ok(bytes)
}

/// The opened document is never written: a verified result lands in the
/// next free `_vNN` sibling, or — in a live editing session — in the
/// working version this process forked earlier. No output path is accepted
/// from the wire. The transaction runs through `PdfDocument::apply`, the
/// same core the agent's `apply_pdf_edits` uses; a working-version edit runs
/// it through that version's `PdfEditSession`, which keeps the undo
/// history. An unlocked handle applies on its pinned document, whose output
/// stays encrypted under the password it holds; the reader asks for that
/// password again to open the output.
fn apply_edits(
    target: &PdfHandleTarget,
    mut transaction: PdfTransaction,
    actor: &str,
    save: PdfSaveMode,
) -> Result<GlassPdfApplyEditsResponse, PdfHandleError> {
    let path = target.path.as_path();
    let Some(base_revision) = transaction.base_revision.clone() else {
        return Err(PdfHandleError::failed(
            "glass_pdf_apply_edits requires base_revision — the revision glass_pdf_open \
             reported; reload the document and retry"
                .to_string(),
        ));
    };
    let actor = {
        let actor = actor.trim();
        if actor.is_empty() {
            host_actor_name()
        } else {
            actor.to_string()
        }
    };
    // The host stamps the actor: a wire-supplied one is overwritten, not
    // preferred, so the ledger records who the host says edited rather than
    // whoever the caller claimed.
    transaction.actor = Some(actor.clone());
    let bytes = read_unchanged(path, base_revision.byte_size, &base_revision.content_hash)?;
    let unwritten = |transaction: PdfTransaction, receipt: PdfEditReceipt, actor: String| {
        GlassPdfApplyEditsResponse {
            output_path: None,
            saved_in_place: false,
            revision: None,
            transaction,
            receipt,
            actor,
        }
    };
    if save == PdfSaveMode::WorkingVersion {
        let mut working = WORKING.lock();
        let saved_in_place = working.forked.contains_key(path);
        // Into the working version this process forked, over exactly the
        // bytes the edit read; otherwise into the next free `_vNN`.
        let write = |verified: &[u8]| {
            if saved_in_place {
                save_working_version(path, &bytes, verified).map(|()| path.to_path_buf())
            } else {
                write_next_version(path, verified).map_err(PdfHandleError::failed)
            }
        };
        let WorkingApply { receipt, written } =
            working.apply(target, &transaction, &bytes, write)?;
        let Some(written) = written else {
            return Ok(unwritten(transaction, receipt, actor));
        };
        working.wrote(&written.path, written.session);
        let revision = crate::glass_pdf::written_file_revision(&written.path, &written.revision)?;
        return Ok(GlassPdfApplyEditsResponse {
            output_path: Some(written.path.to_string_lossy().into_owned()),
            saved_in_place,
            revision: Some(revision),
            transaction,
            receipt,
            actor,
        });
    }
    let (written, receipt) = match &target.unlocked {
        Some(document) => document.apply(&transaction)?,
        None => PdfDocument::open(bytes)?.apply(&transaction)?,
    };
    if !receipt.verification.passed {
        return Ok(unwritten(transaction, receipt, actor));
    }
    let written_revision = written.revision()?.clone();
    let output = write_next_version(path, &written.bytes()?).map_err(PdfHandleError::failed)?;
    let revision = crate::glass_pdf::written_file_revision(&output, &written_revision)?;
    Ok(GlassPdfApplyEditsResponse {
        output_path: Some(output.to_string_lossy().into_owned()),
        saved_in_place: false,
        revision: Some(revision),
        transaction,
        receipt,
        actor,
    })
}

/// Replace the working version with new bytes — but only if the file
/// still holds exactly `read`, the bytes the edit or history step started
/// from. The core checked `base_revision` against what was read; this
/// closes the gap between that read and the write, so another program's
/// save is never silently overwritten: a file that changed is refused as
/// `Changed`, the reader's Reload banner.
fn save_working_version(path: &Path, read: &[u8], verified: &[u8]) -> Result<(), PdfHandleError> {
    let on_disk = std::fs::read(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => PdfHandleError::Missing,
        _ => PdfHandleError::failed(format!("Could not re-read PDF source: {error}")),
    })?;
    if on_disk != read {
        return Err(PdfHandleError::Changed);
    }
    crate::utils::write_file_atomically(path, verified).map_err(|error| {
        PdfHandleError::failed(format!("Could not save the working version: {error}"))
    })
}

// ---------------------------------------------------------------------------
// Working versions and their undo history.
// ---------------------------------------------------------------------------

/// Most working versions that keep an undo history at once. The byte budget
/// below is what bounds memory; this bounds the live PDFium documents,
/// whose fixed per-document cost the multiplier does not model for tiny
/// files.
const MAX_WORKING_HISTORIES: usize = 8;

/// Ceiling on the accounted cost of every kept history together, equal to
/// the reader registry's resident budget (128 MiB on an 8 GB laptop) but
/// separate from it: a working version open in the reader is usually held
/// twice, once by its resident handle and once by its history, so the two
/// together can reach 256 MiB of PDF memory. Past this ceiling the least
/// recently used histories are let go, never the one just used.
const WORKING_HISTORY_BUDGET_BYTES: u64 = RESIDENT_BUDGET_BYTES;

/// One history's own cap on kept revisions, so a single history, charged as
/// `accounted_bytes` with its current revision at the resident file limit,
/// stays within the budget alone: 128 MiB - 4 x 8 MiB = 96 MiB.
const WORKING_HISTORY_LIMITS: PdfSessionLimits = PdfSessionLimits {
    max_history: 32,
    max_retained_bytes: WORKING_HISTORY_BUDGET_BYTES
        - (RESIDENT_COST_MULTIPLIER - 1) * RESIDENT_FILE_LIMIT_BYTES,
};

/// What undo and redo can reach from the revision a reader opened.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct PdfEditHistory {
    pub can_undo: bool,
    pub can_redo: bool,
    /// Why undo reaches no further back, when a limit is why. `None` also
    /// for a file that is not a working version of this run: history lives
    /// in memory and starts with a working version's first edit.
    pub limit: Option<PdfHistoryLimit>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PdfHistoryLimit {
    /// Older steps, or the whole history, were let go to stay within
    /// `MAX_WORKING_HISTORIES`, `WORKING_HISTORY_BUDGET_BYTES` or the
    /// per-history step limit.
    Released,
    /// A document opened with a password keeps no history: holding it
    /// would mean a second copy of the password GlassWork does not keep.
    PasswordProtected,
    /// The working version is larger than `RESIDENT_FILE_LIMIT_BYTES`:
    /// keeping it open would hold several times its size, which the reader
    /// registry refuses to pin for the same reason.
    TooLarge,
}

/// One working version's history and when it was last used.
struct KeptHistory {
    session: PdfEditSession,
    last_used: u64,
}

/// What a working-version apply wrote. The history is held here until
/// `wrote` keeps it, so the map never holds a history ahead of its file.
struct WorkingApply {
    receipt: PdfEditReceipt,
    /// `None` when verification failed: nothing was written, and the
    /// history did not move.
    written: Option<WrittenRevision>,
}

struct WrittenRevision {
    path: PathBuf,
    revision: PdfRevision,
    /// The history the revision is current in, or why none is kept.
    session: Result<PdfEditSession, PdfHistoryLimit>,
}

/// Why `apply_if` refused the output, when the refusal is the host's.
enum Refusal {
    Unverified(Box<PdfEditReceipt>),
    Unwritten(PdfHandleError),
}

/// The working versions this process forked, and the undo history of those
/// it still keeps. Held here, never taken from the wire, so no request can
/// claim a file it did not create; a restart forgets all of it — the next
/// edit forks a fresh version, and the reader says history does not
/// survive a restart.
struct WorkingVersions {
    /// Every working version this process forked: the only files an apply,
    /// undo or redo may overwrite. The value is why no history is kept for
    /// it, when one is not — or, once a history was released, why a fresh
    /// one never reaches the edits before it.
    forked: HashMap<PathBuf, Option<PdfHistoryLimit>>,
    histories: HashMap<PathBuf, KeptHistory>,
    max_histories: usize,
    budget_bytes: u64,
    clock: u64,
}

static WORKING: Lazy<Mutex<WorkingVersions>> = Lazy::new(|| {
    Mutex::new(WorkingVersions::new(
        MAX_WORKING_HISTORIES,
        WORKING_HISTORY_BUDGET_BYTES,
    ))
});

/// A history's charge against the budget: every revision it keeps, plus
/// the live PDFium document of its current revision at the registry's
/// measured `RESIDENT_COST_MULTIPLIER`, less the one copy of that
/// revision's bytes the kept revisions already count.
fn accounted_bytes(session: &PdfEditSession) -> Result<u64, PdfError> {
    let current = session.current().revision()?.byte_size;
    Ok(session.retained_bytes() + (RESIDENT_COST_MULTIPLIER - 1) * current)
}

impl WorkingVersions {
    fn new(max_histories: usize, budget_bytes: u64) -> Self {
        Self {
            forked: HashMap::new(),
            histories: HashMap::new(),
            max_histories,
            budget_bytes,
            clock: 0,
        }
    }

    fn history(&self, path: &Path, opened: &PdfFileRevision) -> PdfEditHistory {
        let kept = self.histories.get(path).filter(|kept| {
            kept.session
                .current()
                .revision()
                .is_ok_and(|current| current.content_hash == opened.content_hash)
        });
        let released = self.forked.get(path) == Some(&Some(PdfHistoryLimit::Released));
        match kept {
            Some(kept) => PdfEditHistory {
                can_undo: kept.session.can_undo(),
                can_redo: kept.session.can_redo(),
                limit: (released || kept.session.history_truncated())
                    .then_some(PdfHistoryLimit::Released),
            },
            None => PdfEditHistory {
                limit: self.forked.get(path).copied().flatten(),
                ..PdfEditHistory::default()
            },
        }
    }

    /// Apply `transaction` to `bytes`, the file's verified current
    /// revision, and `write` the verified output: through the working
    /// version's history while it is still at exactly those bytes, through
    /// a fresh one that starts at them otherwise. The history commits only
    /// once `write` has put the output on disk, so a failed verification or
    /// a failed write leaves a kept history exactly where it was, redo
    /// included.
    fn apply(
        &mut self,
        target: &PdfHandleTarget,
        transaction: &PdfTransaction,
        bytes: &[u8],
        write: impl FnOnce(&[u8]) -> Result<PathBuf, PdfHandleError>,
    ) -> Result<WorkingApply, PdfHandleError> {
        if let Some(document) = &target.unlocked {
            let (output, receipt) = document.apply(transaction)?;
            let written = if receipt.verification.passed {
                Some(WrittenRevision {
                    path: write(&output.bytes()?)?,
                    revision: output.revision()?.clone(),
                    session: Err(PdfHistoryLimit::PasswordProtected),
                })
            } else {
                None
            };
            return Ok(WorkingApply { receipt, written });
        }
        let kept = self
            .histories
            .remove(&target.path)
            .map(|kept| kept.session)
            .filter(|session| {
                session
                    .current()
                    .bytes()
                    .is_ok_and(|current| *current == *bytes)
            });
        let was_kept = kept.is_some();
        let mut session = match kept {
            Some(session) => session,
            None => {
                PdfEditSession::new(PdfDocument::open(bytes.to_vec())?, WORKING_HISTORY_LIMITS)?
            }
        };
        let mut refused = None;
        let mut written_to = None;
        let applied = session.apply_if(transaction, |output, receipt| {
            if !receipt.verification.passed {
                refused = Some(Refusal::Unverified(Box::new(receipt.clone())));
                return Err(PdfError::new(
                    PdfErrorKind::InvalidRequest,
                    "verification failed",
                ));
            }
            match write(&output.bytes()?) {
                Ok(path) => {
                    written_to = Some(path);
                    Ok(())
                }
                Err(error) => {
                    refused = Some(Refusal::Unwritten(error));
                    Err(PdfError::new(
                        PdfErrorKind::InvalidRequest,
                        "the output was not written",
                    ))
                }
            }
        });
        let receipt = match applied {
            Ok((receipt, _)) => receipt.clone(),
            Err(error) => {
                // Unchanged by the refusal: a kept history stays kept, and
                // a fresh one is never kept for a file nothing was written to.
                if was_kept {
                    self.keep(&target.path, session);
                }
                return match refused {
                    Some(Refusal::Unverified(receipt)) => Ok(WorkingApply {
                        receipt: *receipt,
                        written: None,
                    }),
                    Some(Refusal::Unwritten(error)) => Err(error),
                    None => Err(error.into()),
                };
            }
        };
        Ok(WorkingApply {
            written: Some(WrittenRevision {
                // `apply_if` committed, so the admission wrote the output.
                path: written_to.expect("admitted only once written"),
                revision: session.current().revision()?.clone(),
                session: Ok(session),
            }),
            receipt,
        })
    }

    /// Record that `path` now holds the current revision of `session`
    /// (or of a document no history is kept for, and why). A release stays
    /// recorded: the history that follows it starts after edits it cannot
    /// reach, as a history trimmed by its own limits does.
    fn wrote(&mut self, path: &Path, session: Result<PdfEditSession, PdfHistoryLimit>) {
        match session {
            Ok(session) => {
                let limit = self.forked.entry(path.to_path_buf()).or_insert(None);
                if *limit != Some(PdfHistoryLimit::Released) {
                    *limit = None;
                }
                self.keep(path, session);
            }
            Err(limit) => {
                self.histories.remove(path);
                self.forked.insert(path.to_path_buf(), Some(limit));
            }
        }
    }

    /// Keep `session` as `path`'s history, most recently used, then let the
    /// least recently used others go until the count and the budget hold.
    /// One whose current revision is past the resident file limit is not
    /// kept at all.
    fn keep(&mut self, path: &Path, session: PdfEditSession) {
        let too_large = session.current().revision().map_or(true, |revision| {
            revision.byte_size > RESIDENT_FILE_LIMIT_BYTES
        });
        if too_large {
            if let Some(limit) = self.forked.get_mut(path) {
                *limit = Some(PdfHistoryLimit::TooLarge);
            }
            return;
        }
        self.clock += 1;
        self.histories.insert(
            path.to_path_buf(),
            KeptHistory {
                session,
                last_used: self.clock,
            },
        );
        while self.histories.len() > self.max_histories
            || self.accounted_bytes() > self.budget_bytes
        {
            let Some(oldest) = self
                .histories
                .iter()
                .filter(|(kept_path, _)| kept_path.as_path() != path)
                .min_by_key(|(_, kept)| kept.last_used)
                .map(|(kept_path, _)| kept_path.clone())
            else {
                break;
            };
            self.histories.remove(&oldest);
            if let Some(limit) = self.forked.get_mut(&oldest) {
                *limit = Some(PdfHistoryLimit::Released);
            }
        }
    }

    fn accounted_bytes(&self) -> u64 {
        self.histories
            .values()
            .map(|kept| accounted_bytes(&kept.session).unwrap_or(u64::MAX))
            .fold(0, u64::saturating_add)
    }

    /// Undo or redo the working version `target` names, and write the
    /// revision that step makes current — only over the bytes the history
    /// last wrote (`save_working_version`). The reader must be on the
    /// history's current revision: a step from an older handle would undo
    /// an edit its user has not seen, so it is refused as `Changed`. A step
    /// that cannot be written is stepped back, so the history stays at the
    /// file's bytes.
    fn step(
        &mut self,
        target: &PdfHandleTarget,
        step: HistoryStep,
    ) -> Result<GlassPdfHistoryResponse, PdfHandleError> {
        let path = target.path.as_path();
        let Some(mut kept) = self.histories.remove(path) else {
            return Err(PdfHandleError::failed(match self.forked.get(path) {
                Some(Some(PdfHistoryLimit::PasswordProtected)) => {
                    "No undo history is kept for a password-protected PDF.".to_string()
                }
                Some(Some(PdfHistoryLimit::TooLarge)) => {
                    "No undo history is kept for a PDF this large.".to_string()
                }
                Some(Some(PdfHistoryLimit::Released)) => {
                    "This document's undo history was let go to stay within GlassWork's memory \
                     limit."
                        .to_string()
                }
                _ => "This document has no undo history in this session.".to_string(),
            }));
        };
        let result = step_session(&mut kept.session, path, &target.revision, step);
        self.keep(path, kept.session);
        let revision = result?;
        Ok(GlassPdfHistoryResponse {
            output_path: path.to_string_lossy().into_owned(),
            revision: crate::glass_pdf::written_file_revision(path, &revision)?,
        })
    }
}

fn step_session(
    session: &mut PdfEditSession,
    path: &Path,
    opened: &PdfFileRevision,
    step: HistoryStep,
) -> Result<PdfRevision, PdfHandleError> {
    let before = session.current().bytes()?.into_owned();
    if PdfRevision::of(&before).content_hash != opened.content_hash {
        return Err(PdfHandleError::Changed);
    }
    match step {
        HistoryStep::Undo => session.undo()?,
        HistoryStep::Redo => session.redo()?,
    };
    let written = save_working_version(path, &before, &session.current().bytes()?);
    if let Err(error) = written {
        // The step back reopens the revision it left, which the history
        // still keeps; should even that fail, the history is no longer at
        // the file's bytes and the next edit starts a fresh one.
        let _ = match step {
            HistoryStep::Undo => session.redo(),
            HistoryStep::Redo => session.undo(),
        };
        return Err(error);
    }
    Ok(session.current().revision()?.clone())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HistoryStep {
    Undo,
    Redo,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GlassPdfHistoryRequest {
    /// The `pdf_id` from `glass_pdf_open`: the step applies to the working
    /// version it names, and only from the revision it opened.
    pub pdf_id: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct GlassPdfHistoryResponse {
    /// The working version, rewritten in place with the stepped-to bytes.
    pub output_path: String,
    pub revision: PdfFileRevision,
}

/// Undo the last edit of the working version `pdf_id` names: its previous
/// revision, kept in memory, is written back in place. Refused as
/// `Changed` when the file or the reader's revision is not the history's.
#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_pdf_undo_edit(
    request: GlassPdfHistoryRequest,
) -> Result<GlassPdfHistoryResponse, PdfHandleError> {
    step_history(request, HistoryStep::Undo).await
}

/// Redo the edit the last undo of `pdf_id`'s working version took back.
#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_pdf_redo_edit(
    request: GlassPdfHistoryRequest,
) -> Result<GlassPdfHistoryResponse, PdfHandleError> {
    step_history(request, HistoryStep::Redo).await
}

async fn step_history(
    request: GlassPdfHistoryRequest,
    step: HistoryStep,
) -> Result<GlassPdfHistoryResponse, PdfHandleError> {
    tauri::async_runtime::spawn_blocking(move || {
        let target = registry().resolve(&request.pdf_id)?;
        WORKING.lock().step(&target, step)
    })
    .await
    .map_err(|error| worker_failed("history", error))?
}

/// Who a reader edit is attributed to: the OS login name. Never "You", and
/// never "GlassWork" — that is the core's default for the agent, and a
/// human's edit must stay distinguishable from the agent's.
fn host_actor_name() -> String {
    let login = if cfg!(windows) { "USERNAME" } else { "USER" };
    std::env::var(login)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "GlassWork user".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glass_pdf::PdfErrorKind;
    use serde_json::json;
    use sha2::{Digest, Sha256};

    /// Skip (not fail) when the PDFium binding is unavailable, matching the
    /// reader and writer tests.
    fn pdfium_or_skip<T>(result: Result<T, PdfHandleError>, what: &str) -> Option<T> {
        match result {
            Ok(value) => Some(value),
            Err(PdfHandleError::Failed {
                message,
                cause: Some(PdfErrorKind::BackendUnavailable),
            }) => {
                eprintln!("Skipping {what}: {message}");
                None
            }
            Err(error) => panic!("{what} failed: {error}"),
        }
    }

    /// A handle opened without a password on `path`: what `resolve` hands
    /// `apply_edits` for every document but an unlocked one. The revision
    /// is not read there (the transaction's `base_revision` is).
    fn on_file(path: &Path) -> PdfHandleTarget {
        PdfHandleTarget {
            path: path.to_path_buf(),
            revision: PdfFileRevision {
                byte_size: 0,
                modified_millis: 0,
                content_hash: String::new(),
            },
            unlocked: None,
        }
    }

    fn text_pdf(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        crate::document_extract::create_text_pdf(&path, name, "Line one\nLine two").unwrap();
        path
    }

    fn annotate_transaction(bytes: &[u8]) -> PdfTransaction {
        annotate_transaction_at(bytes, [72.0, 700.0])
    }

    fn annotate_transaction_at(bytes: &[u8], at: [f32; 2]) -> PdfTransaction {
        serde_json::from_value(json!({
            "base_revision": {
                "byte_size": bytes.len(),
                "content_hash": PdfRevision::of(bytes).content_hash,
            },
            "edits": [
                {"op": "annotate", "annotations": [
                    {"kind": "sticky_note", "page": 1, "at": at,
                     "contents": "human note"}
                ]}
            ]
        }))
        .expect("the transaction is the wire shape the reader sends")
    }

    /// An explicitly hidden widget still stores `/V` but cannot display it.
    /// Missing `/NeedAppearances` alone is not a reliable negative fixture:
    /// PDFium versions can regenerate the widget appearance without it.
    fn acroform_with_hidden_field(dir: &Path) -> PathBuf {
        fn stream(content: &str) -> String {
            format!(
                "<< /Length {} >>\nstream\n{content}\nendstream",
                content.len()
            )
        }
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R /AcroForm 5 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Annots [6 0 R] \
              /Contents 4 0 R /Resources << /Font << /Helv 7 0 R >> >> >>"
                .to_string(),
            stream("BT /Helv 12 Tf 72 700 Td (Name:) Tj ET"),
            "<< /Fields [6 0 R] /DA (/Helv 0 Tf 0 g) /DR << /Font << /Helv 7 0 R >> >> >>"
                .to_string(),
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /Rect [150 690 400 715] \
              /F 2 /DA (/Helv 10 Tf 0 g) /P 3 0 R >>"
                .to_string(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        ];
        let mut bytes = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (index, body) in objects.iter().enumerate() {
            offsets.push(bytes.len());
            bytes.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", index + 1).as_bytes());
        }
        let xref = bytes.len();
        bytes.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
        );
        for offset in offsets {
            bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        bytes.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );
        let path = dir.join("hidden-field.pdf");
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn apply_forks_a_new_version_and_leaves_the_source_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let source = text_pdf(dir.path(), "report.pdf");
        let before = std::fs::read(&source).unwrap();
        let transaction = annotate_transaction(&before);

        let Some(response) = pdfium_or_skip(
            apply_edits(
                &on_file(&source),
                transaction,
                "tester",
                PdfSaveMode::NewVersion,
            ),
            "apply",
        ) else {
            return;
        };

        assert!(response.receipt.verification.passed);
        assert!(response.receipt.base_revision_guarded);
        assert_eq!(response.actor, "tester");
        assert_eq!(response.transaction.actor.as_deref(), Some("tester"));
        let output = response.output_path.expect("a passed verification writes");
        assert!(!response.saved_in_place);
        assert!(
            output.ends_with("_v02.pdf"),
            "unexpected fork name: {output}"
        );
        // The source file is byte-identical; the fork carries the note.
        assert_eq!(std::fs::read(&source).unwrap(), before);
        assert_ne!(std::fs::read(&output).unwrap(), before);
        let revision = response.revision.expect("revision");
        assert_eq!(
            revision.content_hash,
            format!("{:x}", Sha256::digest(std::fs::read(&output).unwrap()))
        );
    }

    #[test]
    fn apply_requires_base_revision() {
        let dir = tempfile::tempdir().unwrap();
        let source = text_pdf(dir.path(), "report.pdf");
        let transaction: PdfTransaction = serde_json::from_value(json!({
            "edits": [
                {"op": "annotate", "annotations": [
                    {"kind": "sticky_note", "page": 1, "at": [72.0, 700.0],
                     "contents": "human note"}
                ]}
            ]
        }))
        .unwrap();

        match apply_edits(
            &on_file(&source),
            transaction,
            "tester",
            PdfSaveMode::NewVersion,
        ) {
            Err(PdfHandleError::Failed { message, cause }) => {
                assert_eq!(cause, None, "the host refuses, not the core: {message}");
                assert!(
                    message.contains("base_revision"),
                    "unexpected error: {message}"
                );
            }
            other => panic!("a missing base_revision must be refused by name: {other:?}"),
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    /// A stale `base_revision` is refused as the typed `changed` the reader
    /// already recovers from — not as an opaque `failed` message. The guard
    /// runs before PDFium is touched, so this asserts on every machine.
    #[test]
    fn apply_refuses_a_stale_base_revision_as_changed() {
        let dir = tempfile::tempdir().unwrap();
        let source = text_pdf(dir.path(), "report.pdf");
        let bytes = std::fs::read(&source).unwrap();
        let mut transaction = annotate_transaction(&bytes);
        transaction.base_revision = Some(PdfRevision {
            byte_size: 1,
            content_hash: "deadbeef".to_string(),
        });

        let result = apply_edits(
            &on_file(&source),
            transaction,
            "tester",
            PdfSaveMode::NewVersion,
        );
        assert!(
            matches!(result, Err(PdfHandleError::Changed)),
            "a stale base_revision must be refused as changed"
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    /// The reader's open itself (password or not) answers a gone file as
    /// `missing`, not only `source_path`: an open that resolved its path
    /// another way would lose the earlier-version recovery.
    #[test]
    fn open_document_answers_a_gone_file_as_missing() {
        let dir = tempfile::tempdir().unwrap();
        let gone = dir
            .path()
            .join("report_v02.pdf")
            .to_string_lossy()
            .into_owned();
        assert!(matches!(
            open_document(&gone, None),
            Err(PdfHandleError::Missing)
        ));
        let password = PdfPassword::new("secret".to_string()).unwrap();
        assert!(matches!(
            open_document(&gone, Some(password)),
            Err(PdfHandleError::Missing)
        ));
    }

    /// A path that is not on disk is refused at open as `missing` — the kind
    /// the reader offers an earlier version for — while a path that is there
    /// but is not a PDF file stays `failed` with the host's message.
    #[test]
    fn open_refuses_a_path_that_is_not_on_disk_as_missing() {
        let dir = tempfile::tempdir().unwrap();
        let gone = dir.path().join("report_v02.pdf");
        assert!(matches!(
            source_path(&gone.to_string_lossy()),
            Err(PdfHandleError::Missing)
        ));
        let folder = dir.path().join("folder.pdf");
        std::fs::create_dir(&folder).unwrap();
        assert!(matches!(
            source_path(&folder.to_string_lossy()),
            Err(PdfHandleError::Failed { message, .. }) if message.starts_with("PDF file does not exist")
        ));
        let present = dir.path().join("report.pdf");
        std::fs::write(&present, b"%PDF-1.7").unwrap();
        assert_eq!(source_path(&present.to_string_lossy()).unwrap(), present);
    }

    /// A file deleted under an open handle is `missing`, so the reader shows
    /// its missing-file recovery rather than a raw io error.
    #[test]
    fn apply_reports_a_deleted_source_as_missing() {
        let dir = tempfile::tempdir().unwrap();
        let source = text_pdf(dir.path(), "report.pdf");
        let transaction = annotate_transaction(&std::fs::read(&source).unwrap());
        std::fs::remove_file(&source).unwrap();

        let result = apply_edits(
            &on_file(&source),
            transaction,
            "tester",
            PdfSaveMode::NewVersion,
        );
        assert!(
            matches!(result, Err(PdfHandleError::Missing)),
            "a deleted source must be refused as missing"
        );
    }

    /// The host owns attribution: an actor smuggled in on the transaction is
    /// overwritten by the one the command stamped, never preferred.
    #[test]
    fn wire_supplied_actor_is_overwritten_by_the_host() {
        let dir = tempfile::tempdir().unwrap();
        let source = text_pdf(dir.path(), "report.pdf");
        let mut transaction = annotate_transaction(&std::fs::read(&source).unwrap());
        transaction.actor = Some("someone else".to_string());

        let Some(response) = pdfium_or_skip(
            apply_edits(
                &on_file(&source),
                transaction,
                "tester",
                PdfSaveMode::NewVersion,
            ),
            "apply",
        ) else {
            return;
        };

        assert_eq!(response.actor, "tester");
        assert_eq!(response.transaction.actor.as_deref(), Some("tester"));
    }

    #[test]
    fn failed_verification_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let source = acroform_with_hidden_field(dir.path());
        let bytes = std::fs::read(&source).unwrap();
        let transaction: PdfTransaction = serde_json::from_value(json!({
            "base_revision": {
                "byte_size": bytes.len(),
                "content_hash": PdfRevision::of(&bytes).content_hash,
            },
            "edits": [{"op": "fill_form", "fields": {"name": "Ada"}}]
        }))
        .unwrap();

        let Some(response) = pdfium_or_skip(
            apply_edits(
                &on_file(&source),
                transaction,
                "tester",
                PdfSaveMode::NewVersion,
            ),
            "apply fill",
        ) else {
            return;
        };

        assert!(!response.receipt.verification.passed);
        assert_eq!(
            response.receipt.verification.fields_not_visible,
            vec!["name"]
        );
        assert!(response.output_path.is_none());
        assert!(response.revision.is_none());
        // No `_vNN` sibling was forked and the source is untouched.
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        assert_eq!(std::fs::read(&source).unwrap(), bytes);
    }

    #[test]
    fn working_version_forks_once_then_saves_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let source = text_pdf(dir.path(), "report.pdf");
        let before = std::fs::read(&source).unwrap();

        let first = pdfium_or_skip(
            apply_edits(
                &on_file(&source),
                annotate_transaction(&before),
                "tester",
                PdfSaveMode::WorkingVersion,
            ),
            "first apply",
        );
        let Some(first) = first else { return };
        let forked = first.output_path.clone().expect("first edit forks");
        assert!(!first.saved_in_place);

        // The second edit targets the fork the first one created.
        let forked_bytes = std::fs::read(&forked).unwrap();
        let second = pdfium_or_skip(
            apply_edits(
                &on_file(Path::new(&forked)),
                annotate_transaction(&forked_bytes),
                "tester",
                PdfSaveMode::WorkingVersion,
            ),
            "second apply",
        );
        let Some(second) = second else { return };
        assert!(second.saved_in_place);
        assert_eq!(second.output_path.as_deref(), Some(forked.as_str()));
        // Still exactly two files: the source and its one working version.
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
        assert_eq!(std::fs::read(&source).unwrap(), before);
    }

    fn encrypted_user_pdf(dir: &Path) -> PathBuf {
        let path = dir.join("locked.pdf");
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/pdf/generated/encrypted-user.pdf"),
            &path,
        )
        .unwrap();
        path
    }

    /// A `tracing` writer into a shared buffer, so a test can read back
    /// every event emitted on its thread.
    #[derive(Clone, Default)]
    struct CapturedLog(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for CapturedLog {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// The reader's password is printed nowhere on its way through the
    /// host: not by the request's `Debug`, not by any trace at any level
    /// (the command up to its worker, the open, the page calls, the form
    /// listing and an edit), and not in an error or a response.
    #[test]
    fn the_reader_password_never_reaches_debug_tracing_errors_or_responses() {
        const OWNER: &str = "glass-owner-probe";
        const WRONG: &str = "wrong-secret-7731";
        let dir = tempfile::tempdir().unwrap();
        let path = encrypted_user_pdf(dir.path());
        let path_text = path.to_string_lossy().into_owned();
        let request = GlassPdfOpenRequest {
            path: path_text.clone(),
            password: Some(OWNER.to_string()),
        };
        let debug = format!("{request:?} {request:#?}");
        assert!(
            debug.contains("<redacted>") && !debug.contains(OWNER),
            "{debug}"
        );

        let log = CapturedLog::default();
        let writer = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        let mut printed = vec![debug];
        let opened = tracing::subscriber::with_default(subscriber, || {
            // The command itself: the password arrives as a String and is
            // wrapped before its worker starts. The worker runs on another
            // thread, so the same open runs here through `open_document`.
            let refused = tauri::async_runtime::block_on(glass_pdf_open(GlassPdfOpenRequest {
                path: path_text.clone(),
                password: Some(WRONG.to_string()),
            }));
            printed.push(format!("{refused:?}"));
            let nul = tauri::async_runtime::block_on(glass_pdf_open(GlassPdfOpenRequest {
                path: path_text.clone(),
                password: Some(format!("{WRONG}\0")),
            }));
            let nul = nul.expect_err("a NUL password is refused");
            printed.push(format!("{nul:?} {}", serde_json::to_string(&nul).unwrap()));
            let wrong = open_document(&path_text, Some(PdfPassword::new(WRONG.into()).unwrap()));
            printed.push(format!("{wrong:?}"));
            let opened = pdfium_or_skip(
                open_document(&path_text, Some(PdfPassword::new(OWNER.into()).unwrap())),
                "the unlocked open",
            )?;
            printed.push(serde_json::to_string(&opened).unwrap());
            let id = opened.pdf_id.clone();
            registry().render_page(&id, 1, 300).unwrap();
            printed.push(format!("{:?}", registry().page_content(&id, 1).unwrap()));
            printed.push(format!("{:?}", registry().search(&id, "probe", 5).unwrap()));
            let target = registry().resolve(&id).unwrap();
            printed.push(format!("{:?}", form_fields(&target).unwrap()));
            let bytes = std::fs::read(&path).unwrap();
            let applied = apply_edits(
                &target,
                // Inside the probe's 300 x 400 pt page.
                annotate_transaction_at(&bytes, [40.0, 300.0]),
                "tester",
                PdfSaveMode::NewVersion,
            )
            .unwrap();
            printed.push(serde_json::to_string(&applied).unwrap());
            printed.push(format!("{applied:?}"));
            registry().close(&id);
            Some((wrong, applied))
        });
        let Some((wrong, applied)) = opened else {
            return;
        };
        assert!(
            matches!(wrong, Err(PdfHandleError::PasswordIncorrect)),
            "{wrong:?}"
        );
        assert!(applied.receipt.verification.passed, "{applied:?}");
        let logs = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
        let printed = printed.join("\n");
        for secret in [OWNER, WRONG] {
            assert!(!logs.contains(secret), "{secret} traced:\n{logs}");
            assert!(!printed.contains(secret), "{secret} printed:\n{printed}");
        }
    }

    /// The comments panel lists exactly the revision the handle opened —
    /// the one a `{page, index}` delete composed from it is bound to — and
    /// a file changed or removed since is the typed refusal the reader
    /// recovers from, never another revision's list.
    #[test]
    fn the_comment_list_is_the_opened_revision_or_a_typed_refusal() {
        let dir = tempfile::tempdir().unwrap();
        let source = text_pdf(dir.path(), "comments.pdf");
        let bytes = std::fs::read(&source).unwrap();
        let Some(noted) = pdfium_or_skip(
            apply_edits(
                &on_file(&source),
                annotate_transaction(&bytes),
                "tester",
                PdfSaveMode::NewVersion,
            ),
            "the note",
        ) else {
            return;
        };
        let path = PathBuf::from(noted.output_path.expect("a verified note writes"));
        let registry = crate::pdf_handles::PdfHandleRegistry::new(
            RESIDENT_FILE_LIMIT_BYTES,
            RESIDENT_BUDGET_BYTES,
        );
        let (id, _) = registry.open(&path, None).unwrap();
        let target = registry.resolve(&id).unwrap();
        let listed = annotations(&target).unwrap();
        assert_eq!(listed.len(), 1, "{listed:?}");
        let note = &listed[0];
        assert_eq!(note.kind, crate::glass_pdf::AnnotationKind::StickyNote);
        assert_eq!(note.contents.as_deref(), Some("human note"));
        assert_eq!((note.page, note.index), (1, 0));
        // The source's own list is empty: the handle's file, not another.
        let source_handle = registry.open(&source, None).unwrap().0;
        assert!(annotations(&registry.resolve(&source_handle).unwrap())
            .unwrap()
            .is_empty());

        // Another program saves over the version: its list is not this one.
        std::fs::write(&path, &bytes).unwrap();
        assert!(matches!(annotations(&target), Err(PdfHandleError::Changed)));
        std::fs::remove_file(&path).unwrap();
        assert!(matches!(annotations(&target), Err(PdfHandleError::Missing)));
    }

    /// The reader's comment and text-tool edits, in the exact wire shapes
    /// `@glasswork/glasspdf-editor` builds (a `{page, index}` target from the
    /// listing, centred overlay text), verify and read back on a real PDF:
    /// re-worded, drawn, then deleted, each against the revision before it.
    #[test]
    fn the_readers_comment_and_text_edits_verify_on_a_real_pdf() {
        let dir = tempfile::tempdir().unwrap();
        let source = text_pdf(dir.path(), "reader-edits.pdf");
        let bytes = std::fs::read(&source).unwrap();
        let Some(noted) = pdfium_or_skip(
            apply_edits(
                &on_file(&source),
                annotate_transaction(&bytes),
                "tester",
                PdfSaveMode::NewVersion,
            ),
            "the note",
        ) else {
            return;
        };
        let apply = |path: &Path, edit: serde_json::Value| {
            let bytes = std::fs::read(path).unwrap();
            let transaction = serde_json::from_value(json!({
                "base_revision": {
                    "byte_size": bytes.len(),
                    "content_hash": PdfRevision::of(&bytes).content_hash,
                },
                "edits": [edit],
            }))
            .expect("the reader's wire shape");
            let response = apply_edits(
                &on_file(path),
                transaction,
                "tester",
                PdfSaveMode::NewVersion,
            )
            .unwrap();
            assert!(response.receipt.verification.passed, "{response:?}");
            PathBuf::from(response.output_path.expect("a verified edit writes"))
        };
        let listed = |path: &Path| {
            PdfDocument::open(std::fs::read(path).unwrap())
                .unwrap()
                .annotations()
                .unwrap()
        };
        let noted = PathBuf::from(noted.output_path.unwrap());
        let note = &listed(&noted)[0];
        let target = json!({"page": note.page, "index": note.index});

        let reworded = apply(
            &noted,
            json!({"op": "update_annotations",
                   "updates": [{"target": target, "contents": "Checked; fine."}]}),
        );
        assert_eq!(
            listed(&reworded)[0].contents.as_deref(),
            Some("Checked; fine.")
        );

        let drawn = apply(
            &reworded,
            json!({"op": "overlay", "operations": [
                {"kind": "text", "page": 1, "x": 306, "y": 300,
                 "text": "Paid in full", "size": 14, "align": "center"}
            ]}),
        );
        let text = PdfDocument::open(std::fs::read(&drawn).unwrap())
            .unwrap()
            .plain_text()
            .unwrap();
        assert!(text.contains("Paid in full"), "{text}");

        let removed = apply(
            &drawn,
            json!({"op": "remove_annotations", "targets": [target]}),
        );
        assert!(listed(&removed).is_empty(), "{:?}", listed(&removed));
    }

    /// An unlocked handle edits and lists fields through its pinned
    /// document: the file alone cannot be opened again without the password
    /// GlassWork did not keep. The verified output stays encrypted under it.
    #[test]
    fn an_unlocked_handle_edits_and_lists_fields_through_its_pinned_document() {
        let dir = tempfile::tempdir().unwrap();
        let path = encrypted_user_pdf(dir.path());
        let bytes = std::fs::read(&path).unwrap();
        let registry = crate::pdf_handles::PdfHandleRegistry::new(
            crate::pdf_handles::RESIDENT_FILE_LIMIT_BYTES,
            crate::pdf_handles::RESIDENT_BUDGET_BYTES,
        );
        let Some((id, _)) = pdfium_or_skip(
            registry.open(&path, Some(PdfPassword::new("glasspdf".into()).unwrap())),
            "the unlocked open",
        ) else {
            return;
        };
        let target = registry.resolve(&id).unwrap();
        assert!(target.unlocked.is_some());
        // The file alone refuses, which is why the pinned document serves.
        let file_only = PdfHandleTarget {
            unlocked: None,
            ..registry.resolve(&id).unwrap()
        };
        assert!(matches!(
            form_fields(&file_only),
            Err(PdfHandleError::PasswordRequired)
        ));
        assert!(form_fields(&target).unwrap().is_empty());
        assert!(matches!(
            annotations(&file_only),
            Err(PdfHandleError::PasswordRequired)
        ));
        assert!(annotations(&target).unwrap().is_empty());

        let response = apply_edits(
            &target,
            annotate_transaction_at(&bytes, [40.0, 300.0]),
            "tester",
            PdfSaveMode::NewVersion,
        )
        .unwrap();
        assert!(response.receipt.verification.passed, "{response:?}");
        let output = std::fs::read(response.output_path.expect("a verified edit writes")).unwrap();
        assert!(
            output.windows(8).any(|window| window == b"/Encrypt"),
            "the output keeps its encryption"
        );
        let reopened = PdfDocument::open(output).unwrap_err();
        assert_eq!(reopened.kind, PdfErrorKind::PasswordRequired, "{reopened}");
        // The source is unchanged.
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }

    #[test]
    fn unknown_pdf_id_is_rejected() {
        let request = GlassPdfApplyEditsRequest {
            pdf_id: "pdf_no_such_handle".to_string(),
            transaction: annotate_transaction(b"%PDF-1.4\n"),
            actor: "tester".to_string(),
            save: PdfSaveMode::NewVersion,
        };
        let result = tauri::async_runtime::block_on(glass_pdf_apply_edits(request));
        assert!(matches!(result, Err(PdfHandleError::UnknownHandle)));
    }

    /// A handle on `path` opened at `revision`, as `resolve` hands it to a
    /// history step.
    fn opened_at(path: &Path, revision: &PdfFileRevision) -> PdfHandleTarget {
        PdfHandleTarget {
            path: path.to_path_buf(),
            revision: revision.clone(),
            unlocked: None,
        }
    }

    /// Two working-version edits, then the reader's view of them: the file
    /// each one wrote, its revision, and the working version's path.
    struct TwoEdits {
        source: PathBuf,
        working: PathBuf,
        bytes: [Vec<u8>; 3],
        revisions: [PdfFileRevision; 2],
    }

    fn two_working_edits(dir: &Path) -> Option<TwoEdits> {
        let source = text_pdf(dir, "report.pdf");
        let original = std::fs::read(&source).unwrap();
        let first = pdfium_or_skip(
            apply_edits(
                &on_file(&source),
                annotate_transaction(&original),
                "tester",
                PdfSaveMode::WorkingVersion,
            ),
            "first apply",
        )?;
        let working = PathBuf::from(first.output_path.expect("a verified edit writes"));
        let after_first = std::fs::read(&working).unwrap();
        let second = apply_edits(
            &on_file(&working),
            annotate_transaction_at(&after_first, [200.0, 600.0]),
            "tester",
            PdfSaveMode::WorkingVersion,
        )
        .unwrap();
        assert!(second.saved_in_place);
        let after_second = std::fs::read(&working).unwrap();
        Some(TwoEdits {
            source,
            working,
            bytes: [original, after_first, after_second],
            revisions: [
                first.revision.expect("written"),
                second.revision.expect("written"),
            ],
        })
    }

    fn history_at(path: &Path, revision: &PdfFileRevision) -> PdfEditHistory {
        WORKING.lock().history(path, revision)
    }

    fn step(path: &Path, revision: &PdfFileRevision, step: HistoryStep) -> GlassPdfHistoryResponse {
        WORKING
            .lock()
            .step(&opened_at(path, revision), step)
            .unwrap_or_else(|error| panic!("{step:?} failed: {error}"))
    }

    /// Undo writes the working version's previous revision back byte for
    /// byte — the first edit's output, then the original's bytes — and
    /// redo writes the later ones back the same way. The opened source is
    /// never touched, and the open response's history follows each step.
    #[test]
    fn undo_restores_the_previous_bytes_exactly_then_redo() {
        let dir = tempfile::tempdir().unwrap();
        let Some(edits) = two_working_edits(dir.path()) else {
            return;
        };
        let [original, after_first, after_second] = &edits.bytes;
        let working = edits.working.as_path();
        assert_eq!(
            history_at(working, &edits.revisions[1]),
            PdfEditHistory {
                can_undo: true,
                can_redo: false,
                limit: None
            }
        );

        let undone = step(working, &edits.revisions[1], HistoryStep::Undo);
        assert_eq!(undone.output_path, working.to_string_lossy());
        assert_eq!(&std::fs::read(working).unwrap(), after_first);
        assert_eq!(
            undone.revision.content_hash,
            edits.revisions[0].content_hash
        );
        assert_eq!(
            history_at(working, &undone.revision),
            PdfEditHistory {
                can_undo: true,
                can_redo: true,
                limit: None
            }
        );
        let to_original = step(working, &undone.revision, HistoryStep::Undo);
        assert_eq!(&std::fs::read(working).unwrap(), original);
        assert_eq!(
            to_original.revision.content_hash,
            PdfRevision::of(original).content_hash
        );
        assert!(!history_at(working, &to_original.revision).can_undo);

        let redone = step(working, &to_original.revision, HistoryStep::Redo);
        assert_eq!(&std::fs::read(working).unwrap(), after_first);
        let redone = step(working, &redone.revision, HistoryStep::Redo);
        assert_eq!(&std::fs::read(working).unwrap(), after_second);
        assert_eq!(
            redone.revision.content_hash,
            edits.revisions[1].content_hash
        );
        assert_eq!(
            history_at(working, &redone.revision),
            PdfEditHistory {
                can_undo: true,
                can_redo: false,
                limit: None
            }
        );
        // The opened document stays as it was through every step.
        assert_eq!(&std::fs::read(&edits.source).unwrap(), original);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    /// Undo never overwrites a save it did not make: a working version
    /// another program changed is refused as `Changed` and left as that
    /// program wrote it, with the history where it was. A reader still on
    /// an older revision is refused the same way, before anything is read,
    /// and neither one's open response offers a step.
    #[test]
    fn undo_is_refused_when_the_file_changed_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let Some(edits) = two_working_edits(dir.path()) else {
            return;
        };
        let working = edits.working.as_path();

        assert_eq!(
            history_at(working, &edits.revisions[0]),
            PdfEditHistory::default()
        );
        let stale = WORKING
            .lock()
            .step(&opened_at(working, &edits.revisions[0]), HistoryStep::Undo);
        assert!(matches!(stale, Err(PdfHandleError::Changed)), "{stale:?}");
        assert_eq!(std::fs::read(working).unwrap(), edits.bytes[2]);

        let mut external = edits.bytes[2].clone();
        external.extend_from_slice(b"\n% saved by another program\n");
        std::fs::write(working, &external).unwrap();
        let refused = WORKING
            .lock()
            .step(&opened_at(working, &edits.revisions[1]), HistoryStep::Undo);
        assert!(
            matches!(refused, Err(PdfHandleError::Changed)),
            "{refused:?}"
        );
        assert_eq!(std::fs::read(working).unwrap(), external);
        // Stepped back: the history is still at the revision it wrote.
        assert!(history_at(working, &edits.revisions[1]).can_undo);
        let reopened = PdfFileRevision {
            byte_size: external.len() as u64,
            modified_millis: 0,
            content_hash: PdfRevision::of(&external).content_hash,
        };
        assert_eq!(history_at(working, &reopened), PdfEditHistory::default());
    }

    /// Another program's save of the working version is the base of the
    /// next edit there: that edit starts a fresh history at those bytes
    /// instead of running on the kept one (whose current revision is not
    /// the edit's base), saves in place, and undo writes the other
    /// program's bytes back exactly.
    #[test]
    fn an_edit_after_an_external_save_starts_a_fresh_history_at_its_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let Some(edits) = two_working_edits(dir.path()) else {
            return;
        };
        let working = edits.working.as_path();
        let external = std::fs::read(text_pdf(dir.path(), "external.pdf")).unwrap();
        assert_ne!(external, edits.bytes[2]);
        std::fs::write(working, &external).unwrap();

        let response = apply_edits(
            &on_file(working),
            annotate_transaction(&external),
            "tester",
            PdfSaveMode::WorkingVersion,
        )
        .unwrap_or_else(|error| panic!("the edit on the external save failed: {error}"));
        assert!(response.saved_in_place);
        assert_eq!(
            response.output_path.as_deref(),
            Some(&*working.to_string_lossy())
        );
        let revision = response.revision.expect("written");
        assert_eq!(
            history_at(working, &revision),
            PdfEditHistory {
                can_undo: true,
                can_redo: false,
                limit: None
            }
        );
        let undone = step(working, &revision, HistoryStep::Undo);
        assert_eq!(std::fs::read(working).unwrap(), external);
        assert!(!history_at(working, &undone.revision).can_undo);
    }

    /// A verified edit whose write fails leaves the kept history exactly as
    /// it was, redo included: the history never runs ahead of the file, and
    /// the revisions it kept stay reachable.
    #[test]
    fn a_failed_in_place_save_keeps_the_history_where_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let Some(edits) = two_working_edits(dir.path()) else {
            return;
        };
        let working = edits.working.as_path();
        let after_first = &edits.bytes[1];
        let undone = step(working, &edits.revisions[1], HistoryStep::Undo);
        let both_ways = PdfEditHistory {
            can_undo: true,
            can_redo: true,
            limit: None,
        };
        assert_eq!(history_at(working, &undone.revision), both_ways);

        let failed = WORKING.lock().apply(
            &on_file(working),
            &annotate_transaction_at(after_first, [300.0, 500.0]),
            after_first,
            |_: &[u8]| Err(PdfHandleError::Changed),
        );
        match failed {
            Err(PdfHandleError::Changed) => {}
            Err(other) => panic!("the write's error must surface: {other:?}"),
            Ok(_) => panic!("a failed write must fail the apply"),
        }
        assert_eq!(&std::fs::read(working).unwrap(), after_first);
        assert_eq!(history_at(working, &undone.revision), both_ways);
        step(working, &undone.revision, HistoryStep::Redo);
        assert_eq!(std::fs::read(working).unwrap(), edits.bytes[2]);
    }

    /// Only a working version this run forked has a history: the opened
    /// source reports none, refuses a step without touching the file, and
    /// a failed verification there keeps nothing either.
    #[test]
    fn history_is_empty_for_a_non_working_version_path() {
        let dir = tempfile::tempdir().unwrap();
        let source = acroform_with_hidden_field(dir.path());
        let bytes = std::fs::read(&source).unwrap();
        let revision = PdfFileRevision {
            byte_size: bytes.len() as u64,
            modified_millis: 0,
            content_hash: PdfRevision::of(&bytes).content_hash,
        };
        let transaction: PdfTransaction = serde_json::from_value(json!({
            "base_revision": {
                "byte_size": bytes.len(),
                "content_hash": PdfRevision::of(&bytes).content_hash,
            },
            "edits": [{"op": "fill_form", "fields": {"name": "Ada"}}]
        }))
        .unwrap();
        let Some(response) = pdfium_or_skip(
            apply_edits(
                &on_file(&source),
                transaction,
                "tester",
                PdfSaveMode::WorkingVersion,
            ),
            "apply fill",
        ) else {
            return;
        };
        assert!(response.output_path.is_none());

        assert_eq!(history_at(&source, &revision), PdfEditHistory::default());
        assert!(!WORKING.lock().histories.contains_key(&source));
        for direction in [HistoryStep::Undo, HistoryStep::Redo] {
            let result = WORKING
                .lock()
                .step(&opened_at(&source, &revision), direction);
            match result {
                Err(PdfHandleError::Failed { message, cause }) => {
                    assert_eq!(cause, None);
                    assert!(message.contains("no undo history"), "{message}");
                }
                other => panic!("{direction:?} on the source must be refused: {other:?}"),
            }
        }
        assert_eq!(std::fs::read(&source).unwrap(), bytes);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    /// Past the history count the least recently used working version's
    /// history goes, not the oldest-forked one, and its open response then
    /// says it was released; past the byte budget the same happens to fit
    /// the bytes. The history just used is never the one let go.
    #[test]
    fn the_history_cap_evicts_the_least_recently_used_entry() {
        let dir = tempfile::tempdir().unwrap();
        let source = text_pdf(dir.path(), "report.pdf");
        let bytes = std::fs::read(&source).unwrap();
        let Some(document) = pdfium_or_skip(
            PdfDocument::open(bytes.clone()).map_err(PdfHandleError::from),
            "open",
        ) else {
            return;
        };
        let session =
            |document: PdfDocument| PdfEditSession::new(document, WORKING_HISTORY_LIMITS).unwrap();
        let paths = ["a", "b", "c"].map(|name| dir.path().join(format!("{name}_v02.pdf")));
        let revision = PdfFileRevision {
            byte_size: bytes.len() as u64,
            modified_millis: 0,
            content_hash: PdfRevision::of(&bytes).content_hash,
        };

        let mut working = WorkingVersions::new(2, u64::MAX);
        working.wrote(&paths[0], Ok(session(document)));
        working.wrote(
            &paths[1],
            Ok(session(PdfDocument::open(bytes.clone()).unwrap())),
        );
        // Touch a: b is now the least recently used.
        let a = working.histories.remove(&paths[0]).unwrap();
        working.keep(&paths[0], a.session);
        working.wrote(
            &paths[2],
            Ok(session(PdfDocument::open(bytes.clone()).unwrap())),
        );
        let mut kept: Vec<_> = working.histories.keys().cloned().collect();
        kept.sort();
        assert_eq!(kept, vec![paths[0].clone(), paths[2].clone()]);
        assert_eq!(
            working.history(&paths[1], &revision).limit,
            Some(PdfHistoryLimit::Released)
        );
        assert_eq!(working.history(&paths[0], &revision).limit, None);
        // A later edit there starts a fresh history, which still cannot
        // reach the released edits and keeps saying why.
        working.wrote(
            &paths[1],
            Ok(session(PdfDocument::open(bytes.clone()).unwrap())),
        );
        assert_eq!(
            working.history(&paths[1], &revision),
            PdfEditHistory {
                can_undo: false,
                can_redo: false,
                limit: Some(PdfHistoryLimit::Released),
            }
        );

        // One history's charge is its bytes plus the live document's.
        let one = accounted_bytes(&working.histories[&paths[1]].session).unwrap();
        assert_eq!(one, RESIDENT_COST_MULTIPLIER * bytes.len() as u64);
        let mut budgeted = WorkingVersions::new(MAX_WORKING_HISTORIES, 2 * one - 1);
        budgeted.wrote(
            &paths[0],
            Ok(session(PdfDocument::open(bytes.clone()).unwrap())),
        );
        budgeted.wrote(
            &paths[1],
            Ok(session(PdfDocument::open(bytes.clone()).unwrap())),
        );
        assert_eq!(
            budgeted.histories.keys().collect::<Vec<_>>(),
            vec![&paths[1]],
            "two histories over the budget keep only the one just used"
        );
        assert_eq!(
            budgeted.history(&paths[0], &revision).limit,
            Some(PdfHistoryLimit::Released)
        );
        // Even alone over the budget, the history just used stays: its own
        // limits, not eviction, bound it.
        let mut tight = WorkingVersions::new(MAX_WORKING_HISTORIES, one - 1);
        tight.wrote(&paths[2], Ok(session(PdfDocument::open(bytes).unwrap())));
        assert!(tight.histories.contains_key(&paths[2]));
    }

    /// A password-protected working version is still saved in place, but
    /// keeps no history, and its open response says why.
    #[test]
    fn a_password_protected_working_version_keeps_no_history() {
        let dir = tempfile::tempdir().unwrap();
        let path = encrypted_user_pdf(dir.path());
        let bytes = std::fs::read(&path).unwrap();
        let registry = crate::pdf_handles::PdfHandleRegistry::new(
            crate::pdf_handles::RESIDENT_FILE_LIMIT_BYTES,
            crate::pdf_handles::RESIDENT_BUDGET_BYTES,
        );
        let Some((id, _)) = pdfium_or_skip(
            registry.open(&path, Some(PdfPassword::new("glasspdf".into()).unwrap())),
            "the unlocked open",
        ) else {
            return;
        };
        let response = apply_edits(
            &registry.resolve(&id).unwrap(),
            annotate_transaction_at(&bytes, [40.0, 300.0]),
            "tester",
            PdfSaveMode::WorkingVersion,
        )
        .unwrap();
        let output = PathBuf::from(response.output_path.expect("a verified edit writes"));
        let history = history_at(&output, &response.revision.expect("written"));
        assert_eq!(
            history,
            PdfEditHistory {
                can_undo: false,
                can_redo: false,
                limit: Some(PdfHistoryLimit::PasswordProtected),
            }
        );
        assert!(!WORKING.lock().histories.contains_key(&output));
    }
}
