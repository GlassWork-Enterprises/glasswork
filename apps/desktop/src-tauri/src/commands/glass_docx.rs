use super::glass_docx_history::{trim_all, WorkingHistory};
use crate::glass_docx::{
    DocxAnchor, DocxCapabilities, DocxComment, DocxDescriptor, DocxEditReceipt, DocxFormat,
    DocxHeaderFooterKind, DocxHeaderFooterVariant, DocxImage, DocxImagePlacement, DocxLimitation,
    DocxLink, DocxOperation, DocxParagraph, DocxParagraphStyle, DocxResolvedAnchor,
    DocxResourceLimits, DocxSearchHit, DocxSection, DocxStructure, DocxTable, DocxTrackedChange,
    DocxTransaction,
};
use crate::storage::artifact_versions::write_next_version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::UNIX_EPOCH;
use tauri::AppHandle;

#[derive(Debug, Clone, Deserialize)]
pub struct GlassDocxOpenRequest {
    pub path: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GlassDocxReadSourceRequest {
    pub path: String,
    pub expected_revision: DocxFileRevision,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GlassDocxSearchRequest {
    pub path: String,
    pub query: String,
    #[serde(default = "default_search_limit")]
    pub max_results: usize,
}

fn default_search_limit() -> usize {
    200
}

#[derive(Debug, Clone, Deserialize)]
pub struct GlassDocxResolveAnchorRequest {
    pub path: String,
    pub anchor: DocxAnchor,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GlassDocxFileStatusRequest {
    pub path: String,
    pub expected_revision: DocxFileRevision,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GlassDocxOpenExternalRequest {
    pub path: String,
    pub app: DocxExternalApp,
}

/// The reader's editing facade. The transaction is the same
/// `DocxTransaction` the agent's `docx_edit` compiles to, so a human edit
/// and an agent edit are provably the same operation.
#[derive(Debug, Clone, Deserialize)]
pub struct GlassDocxApplyRequest {
    pub path: String,
    pub transaction: DocxTransaction,
    #[serde(default)]
    pub save: DocxSaveMode,
}

/// Insert a picture the user chose. The reader names a FILE; the host reads
/// it, so image bytes never cross IPC as JSON and never enter the ledger.
#[derive(Debug, Clone, Deserialize)]
pub struct GlassDocxInsertImageRequest {
    pub path: String,
    pub base_revision: crate::glass_docx::DocxRevision,
    /// The paragraph of the body, a header or a footer to place it after;
    /// `None` with no `before` appends it to the body.
    #[serde(default)]
    pub after: Option<DocxAnchor>,
    /// The paragraph to place it before, in place of `after`: a picture
    /// inserted at the start of a line goes above it.
    #[serde(default)]
    pub before: Option<DocxAnchor>,
    pub image_path: String,
    pub alt_text: String,
    /// Passed to the core as asked, so a picture inserted with Track Changes
    /// on is the author's insertion, never saved untracked.
    #[serde(default)]
    pub track_changes: bool,
    #[serde(default)]
    pub save: DocxSaveMode,
}

/// Change a picture: swap placement `placement_index` for a file the user
/// picked. The host reads the file, and sizes the new picture from that
/// placement as it finds it in the document on disk now — never from what
/// the reader last saw, which an autosave may have moved on.
#[derive(Debug, Clone, Deserialize)]
pub struct GlassDocxReplaceImageRequest {
    pub path: String,
    pub base_revision: crate::glass_docx::DocxRevision,
    /// The paragraph holding the picture, as `image_placements` names it.
    pub anchor: DocxAnchor,
    /// The picture's `image_placements` index at `base_revision`. It must
    /// still name a picture in `anchor`'s paragraph in the file on disk.
    pub placement_index: usize,
    pub image_path: String,
    pub alt_text: String,
    /// Passed to the core as asked, so a change made with Track Changes on
    /// is the old picture's deletion and the new one's insertion, or refused
    /// by name, never saved untracked.
    #[serde(default)]
    pub track_changes: bool,
    #[serde(default)]
    pub save: DocxSaveMode,
}

/// Put a logo the user chose at the top of one header or footer slot. The
/// host reads the file and sizes it as the agent does
/// (`DocxImageSpec::within_header`); the core keeps the slot's text.
#[derive(Debug, Clone, Deserialize)]
pub struct GlassDocxSetHeaderFooterImageRequest {
    pub path: String,
    pub base_revision: crate::glass_docx::DocxRevision,
    pub kind: DocxHeaderFooterKind,
    #[serde(default)]
    pub variant: DocxHeaderFooterVariant,
    /// Zero-based, as `sections` numbers them at `base_revision`; `None`
    /// is the first section.
    #[serde(default)]
    pub section: Option<usize>,
    pub image_path: String,
    pub alt_text: String,
    /// Passed to the core as asked: it saves the logo untracked and its
    /// receipt says so.
    #[serde(default)]
    pub track_changes: bool,
    #[serde(default)]
    pub save: DocxSaveMode,
}

/// Undo the reader's latest save into a working version this process
/// forked: its bytes before that save are written back.
#[derive(Debug, Clone, Deserialize)]
pub struct GlassDocxUndoRequest {
    pub path: String,
    /// The working version as the reader holds it. The file on disk must
    /// still be exactly this, or nothing is written.
    pub expected_revision: DocxFileRevision,
    /// A save's id (`DocxReaderHistory::save`): undo to the save BEFORE
    /// that one, skipping every save after it. The reader names the save
    /// its pages were drawn from once the browser has undone the typing
    /// since. An id, not a hash: a later save can repeat the drawn save's
    /// bytes exactly. `None` undoes the latest save.
    #[serde(default)]
    pub before: Option<u64>,
}

/// Redo the save the last undo into a working version took back.
#[derive(Debug, Clone, Deserialize)]
pub struct GlassDocxRedoRequest {
    pub path: String,
    pub expected_revision: DocxFileRevision,
}

/// Where a verified reader edit lands. Neither mode ever writes a file this
/// process did not create: the document the user opened stays as the undo.
#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DocxSaveMode {
    /// Every edit is its own `_vNN` sibling.
    #[default]
    NewVersion,
    /// A live editing session, autosaved the way an online editor does it:
    /// the first edit forks the next `_vNN`, and later edits to that fork
    /// are saved into it.
    WorkingVersion,
}

#[derive(Debug, Clone, Serialize)]
pub struct GlassDocxApplyResponse {
    /// The file the verified bytes were written to: a new `_vNN` sibling,
    /// or the working version saved in place. `None` when verification
    /// failed and nothing was written.
    pub output_path: Option<String>,
    /// True when `output_path` is the working version this session forked
    /// earlier, overwritten rather than created.
    pub saved_in_place: bool,
    pub revision: Option<DocxFileRevision>,
    /// The transaction as applied — author and date stamped by the host —
    /// so the ledger records what ran, not what was sent.
    pub transaction: DocxTransaction,
    pub receipt: DocxEditReceipt,
}

/// Whether the reader can undo or redo in this file: true only for a
/// working version this process forked, while its saves are retained.
#[derive(Debug, Clone, Copy, Default, Serialize, PartialEq, Eq)]
pub struct DocxReaderHistory {
    pub can_undo: bool,
    pub can_redo: bool,
    /// The id of the save the file holds, when it is a working version
    /// holding its current save: what `GlassDocxUndoRequest::before` names
    /// for pages drawn from it. `None` for any other file (the document the
    /// user opened, another program's save not yet adopted).
    pub save: Option<u64>,
}

/// An undo or redo written into a working version: the bytes of an earlier
/// save, exactly, so there is no receipt to verify. The ledger row records
/// `from_revision` and `to_revision`. `to_revision` is a revision an earlier
/// row saved or started from, with one exception: another program's save
/// the reader reloaded is a step of its own (`WorkingHistory::adopt`) that
/// no row produced, so a row naming it gives only its hash and cannot be
/// replayed from the ledger.
#[derive(Debug, Clone, Serialize)]
pub struct GlassDocxHistoryResponse {
    pub output_path: String,
    pub revision: DocxFileRevision,
    pub from_revision: crate::glass_docx::DocxRevision,
    pub to_revision: crate::glass_docx::DocxRevision,
    pub history: DocxReaderHistory,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DocxExternalApp {
    Preferred,
    Default,
}

#[derive(Debug, Clone, Serialize)]
pub struct GlassDocxOpenExternalResponse {
    pub app: DocxExternalApp,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxFileRevision {
    pub byte_size: u64,
    pub modified_millis: u64,
    pub content_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DocxFileStatusKind {
    Unchanged,
    Changed,
    Missing,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxFileStatus {
    pub status: DocxFileStatusKind,
    pub current_revision: Option<DocxFileRevision>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DocxReaderCompatibility {
    pub renderer: String,
    pub pagination: String,
    pub fidelity_warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GlassDocxOpenResponse {
    pub path: String,
    pub title: Option<String>,
    pub format: DocxFormat,
    pub capabilities: DocxCapabilities,
    pub limits: DocxResourceLimits,
    pub structure: DocxStructure,
    pub paragraphs: Vec<DocxParagraph>,
    pub tables: Vec<DocxTable>,
    pub images: Vec<DocxImage>,
    pub links: Vec<DocxLink>,
    pub comments: Vec<DocxComment>,
    pub comment_thread_warning: Option<String>,
    pub tracked_changes: Vec<DocxTrackedChange>,
    pub review_warnings: Vec<String>,
    pub paragraph_styles: Vec<DocxParagraphStyle>,
    pub fonts: Vec<String>,
    pub limitations: Vec<DocxLimitation>,
    pub limitations_complete: bool,
    /// Where the document's pictures sit (`DocxDocument::image_placements`),
    /// so the reader knows which one it may offer to change. `None` when the
    /// core could not read them: the reader says so rather than guess.
    pub image_placements: Option<Vec<DocxImagePlacement>>,
    /// Each section's header and footer slots (`DocxDocument::sections`),
    /// so the reader can offer the ones the core can set. `None` when the
    /// core could not read them: the reader then offers the first
    /// section's default slot only.
    pub sections: Option<Vec<DocxSection>>,
    /// Undo and redo for this file in this process (`glass_docx_undo`).
    pub history: DocxReaderHistory,
    pub revision: DocxFileRevision,
    pub reader_compatibility: DocxReaderCompatibility,
    pub preferred_external_app: Option<String>,
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_docx_open(
    request: GlassDocxOpenRequest,
) -> Result<GlassDocxOpenResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let path = docx_path(&request.path)?;
        let bytes = std::fs::read(&path).map_err(|error| {
            format!(
                "Could not read DOCX source: {}",
                crate::utils::describe_read_error(&error)
            )
        })?;
        let revision = file_revision(&path, &bytes)?;
        let document = crate::glass_docx::DocxDocument::open(bytes)?;
        if document.source_bytes().len() as u64 != revision.byte_size {
            return Err(
                "GlassDocx retained package size did not match its source revision.".to_string(),
            );
        }
        // The inspection's warnings are not carried: they say the list may
        // omit pictures (in comments, AlternateContent branches, VML). The
        // reader names a picture-only paragraph only when the rendered
        // picture nodes between two stamped paragraphs equal the listed
        // ones in number, so an omission turns Change picture off there
        // instead of aiming it. One case remains: a gap holding both an
        // omitted picture that renders and a listed one that draws nothing
        // agrees in count, so the pairing can name the wrong paragraph.
        let image_placements = document
            .image_placements()
            .ok()
            .map(|inspection| inspection.placements);
        let sections = document.sections().ok();
        Ok(open_response(
            path,
            document.descriptor().clone(),
            image_placements,
            sections,
            revision,
        ))
    })
    .await
    .map_err(|error| format!("GlassDocx open worker failed: {error}"))?
}

/// The file's own bytes, not JSON. They carry no revision: this refuses a
/// file that is not the expected one, and the viewer hashes them again before
/// it draws.
#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_docx_read_source(
    request: GlassDocxReadSourceRequest,
) -> Result<tauri::ipc::Response, String> {
    let bytes = tauri::async_runtime::spawn_blocking(move || {
        let path = docx_path(&request.path)?;
        let bytes = std::fs::read(&path).map_err(|error| {
            format!(
                "Could not read DOCX source: {}",
                crate::utils::describe_read_error(&error)
            )
        })?;
        let revision = file_revision(&path, &bytes)?;
        if revision.content_hash != request.expected_revision.content_hash {
            return Err(
                "The DOCX changed outside GlassWork before rendering. Reload the document."
                    .to_string(),
            );
        }
        Ok(bytes)
    })
    .await
    .map_err(|error| format!("GlassDocx source worker failed: {error}"))??;
    Ok(tauri::ipc::Response::new(bytes))
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_docx_search(
    request: GlassDocxSearchRequest,
) -> Result<Vec<DocxSearchHit>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let document = read_document(&request.path)?;
        Ok(document.search(&request.query, request.max_results))
    })
    .await
    .map_err(|error| format!("GlassDocx search worker failed: {error}"))?
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_docx_resolve_anchor(
    request: GlassDocxResolveAnchorRequest,
) -> Result<DocxResolvedAnchor, String> {
    tauri::async_runtime::spawn_blocking(move || {
        read_document(&request.path)?.resolve_anchor(&request.anchor)
    })
    .await
    .map_err(|error| format!("GlassDocx anchor worker failed: {error}"))?
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_docx_file_status(
    request: GlassDocxFileStatusRequest,
) -> Result<DocxFileStatus, String> {
    tauri::async_runtime::spawn_blocking(move || {
        file_status(&request.path, &request.expected_revision)
    })
    .await
    .map_err(|error| format!("GlassDocx status worker failed: {error}"))?
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_docx_save_as(
    app: AppHandle,
    request: GlassDocxReadSourceRequest,
) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    tauri::async_runtime::spawn_blocking(move || {
        let source = docx_path(&request.path)?;
        let ext = source
            .extension()
            .and_then(|s| s.to_str())
            .ok_or("Missing document extension")?;
        let Some(chosen) = app
            .dialog()
            .file()
            .set_title("Save As — save a copy")
            .set_file_name(format!(
                "{} copy.{ext}",
                source.file_stem().unwrap_or_default().to_string_lossy()
            ))
            .add_filter("Word document", &[ext])
            .blocking_save_file()
        else {
            return Ok(None);
        };
        let mut destination = chosen.into_path().map_err(|_| "Choose a local file")?;
        if destination.extension().is_none() {
            destination.set_extension(ext);
        }
        if !destination
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case(ext))
        {
            return Err(format!("Choose a .{ext} file"));
        }
        if destination.exists() {
            return Err("Choose a new name to keep the existing file unchanged.".into());
        }
        save_docx_copy(request, Some(destination)).map(Some)
    })
    .await
    .map_err(|e| format!("Save As failed: {e}"))?
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_docx_word_snapshot(
    request: GlassDocxReadSourceRequest,
) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || save_docx_copy(request, None))
        .await
        .map_err(|e| format!("Word snapshot failed: {e}"))?
}

fn save_docx_copy(
    request: GlassDocxReadSourceRequest,
    destination: Option<PathBuf>,
) -> Result<String, String> {
    use crate::storage::artifact_versions::{
        publish_artifact_with_validation, ArtifactPublication,
    };
    let path = docx_path(&request.path)?;
    let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
    if file_revision(&path, &bytes)?.content_hash != request.expected_revision.content_hash {
        return Err("Document changed on disk. Reload it before saving a copy.".into());
    }
    let output = if let Some(dest) = destination {
        publish_artifact_with_validation(
            &dest,
            ArtifactPublication::NewVersion,
            Some(&path),
            |file| std::fs::write(file, &bytes).map_err(|e| e.to_string()),
            |_| Ok(()),
        )?
        .0
    } else {
        write_next_version(&path, &bytes)?
    };
    Ok(output.to_string_lossy().into_owned())
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_docx_open_external(
    app_handle: AppHandle,
    request: GlassDocxOpenExternalRequest,
) -> Result<GlassDocxOpenExternalResponse, String> {
    let path = docx_path(&request.path)?;
    let word = match request.app {
        DocxExternalApp::Preferred => word_command(),
        DocxExternalApp::Default => None,
    };
    let app = if let Some(command) = word {
        open_in_word(&path, command)?;
        DocxExternalApp::Preferred
    } else {
        crate::artifact_export::open(app_handle, path.to_string_lossy().into_owned())?;
        DocxExternalApp::Default
    };
    Ok(GlassDocxOpenExternalResponse { app })
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_docx_apply(
    request: GlassDocxApplyRequest,
) -> Result<GlassDocxApplyResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        #[cfg(feature = "eval-runner")]
        crate::desktop_eval::checkpoint(
            "docx_apply",
            std::path::Path::new(&request.path),
            serde_json::json!({"boundary":"before_apply"}),
        );
        apply(&request.path, request.transaction, request.save)
    })
    .await
    .map_err(|error| format!("GlassDocx apply worker failed: {error}"))?
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_docx_insert_image(
    request: GlassDocxInsertImageRequest,
) -> Result<GlassDocxApplyResponse, String> {
    tauri::async_runtime::spawn_blocking(move || insert_image(request))
        .await
        .map_err(|error| format!("GlassDocx image worker failed: {error}"))?
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_docx_replace_image(
    request: GlassDocxReplaceImageRequest,
) -> Result<GlassDocxApplyResponse, String> {
    tauri::async_runtime::spawn_blocking(move || replace_image(request))
        .await
        .map_err(|error| format!("GlassDocx image worker failed: {error}"))?
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_docx_set_header_footer_image(
    request: GlassDocxSetHeaderFooterImageRequest,
) -> Result<GlassDocxApplyResponse, String> {
    tauri::async_runtime::spawn_blocking(move || set_header_footer_image(request))
        .await
        .map_err(|error| format!("GlassDocx image worker failed: {error}"))?
}

/// The core takes owned bytes and sizes them (`DocxImageSpec::fitted`); the
/// host's part is reading a file the user picked. A picture placed in a
/// header or footer is scaled to a header's height, as a logo is.
fn insert_image(request: GlassDocxInsertImageRequest) -> Result<GlassDocxApplyResponse, String> {
    let image = crate::glass_docx::DocxImageSpec::fitted(
        read_picked_image(&request.image_path)?,
        request.alt_text,
    )?;
    let in_header_or_footer = request
        .after
        .as_ref()
        .or(request.before.as_ref())
        .is_some_and(|anchor| anchor.part != crate::glass_docx::MAIN_DOCUMENT_PART);
    let transaction = DocxTransaction {
        base_revision: Some(request.base_revision),
        track_changes: request.track_changes,
        author: None,
        date: None,
        edits: vec![DocxOperation::InsertImage {
            after: request.after,
            before: request.before,
            image: if in_header_or_footer {
                image.within_header()
            } else {
                image
            },
        }],
    };
    let mut response = apply(&request.path, transaction, request.save)?;
    strip_image_bytes(&mut response.transaction);
    Ok(response)
}

/// The new picture is as wide as the one it replaces, as that picture sits
/// in the file on disk NOW (`DocxImageSpec::fitted_within`), and takes its
/// frame: a floating picture keeps its position and wrap, and the text
/// beside it keeps its bytes. A placement index that no longer names a
/// picture in the anchored paragraph there is refused before the chosen
/// image file is read; the rest — a text box, a linked picture, Track
/// Changes — the core refuses by name.
fn replace_image(request: GlassDocxReplaceImageRequest) -> Result<GlassDocxApplyResponse, String> {
    let path = docx_path(&request.path)?;
    let bytes = std::fs::read(&path).map_err(|error| {
        format!(
            "Could not read DOCX source: {}",
            crate::utils::describe_read_error(&error)
        )
    })?;
    let document = crate::glass_docx::DocxDocument::open(bytes.clone())?;
    let placement = document
        .image_placements()?
        .placements
        .into_iter()
        .nth(request.placement_index)
        .filter(|placement| {
            placement.anchor.part == request.anchor.part
                && placement.anchor.paragraph_id == request.anchor.paragraph_id
        })
        .ok_or(
            "that picture is not in that paragraph in the saved document; it may have \
             changed since the pages were drawn — click the picture again and retry",
        )?;
    let image_bytes = read_picked_image(&request.image_path)?;
    let image = match placement.geometry.edit_size_twips {
        Some(frame) => crate::glass_docx::DocxImageSpec::fitted_within(
            image_bytes,
            request.alt_text,
            frame.width_twips,
        )?,
        // Its size is missing or unreadable: the natural size, fitted.
        None => crate::glass_docx::DocxImageSpec::fitted(image_bytes, request.alt_text)?,
    };
    let transaction = DocxTransaction {
        base_revision: Some(request.base_revision),
        track_changes: request.track_changes,
        author: None,
        date: None,
        edits: vec![DocxOperation::ReplaceImage {
            anchor: request.anchor,
            image,
            placement_index: Some(placement.placement_index),
        }],
    };
    let mut response = apply_opened(path, bytes, document, transaction, request.save)?;
    strip_image_bytes(&mut response.transaction);
    Ok(response)
}

/// A logo sized as every host sizes one: its natural size fitted to the
/// page, then scaled down to a header's height. Which slot, and whether
/// its part can take a logo, the core decides.
fn set_header_footer_image(
    request: GlassDocxSetHeaderFooterImageRequest,
) -> Result<GlassDocxApplyResponse, String> {
    let image = crate::glass_docx::DocxImageSpec::fitted(
        read_picked_image(&request.image_path)?,
        request.alt_text,
    )?
    .within_header();
    let transaction = DocxTransaction {
        base_revision: Some(request.base_revision),
        track_changes: request.track_changes,
        author: None,
        date: None,
        edits: vec![DocxOperation::SetHeaderFooterImage {
            kind: request.kind,
            variant: request.variant,
            section: request.section,
            image,
        }],
    };
    let mut response = apply(&request.path, transaction, request.save)?;
    strip_image_bytes(&mut response.transaction);
    Ok(response)
}

/// A picture the user picked: a PNG or JPEG file no larger than the core
/// accepts. The reader names the FILE, so the bytes never cross IPC.
fn read_picked_image(image_path: &str) -> Result<Vec<u8>, String> {
    let image_path = PathBuf::from(image_path.trim());
    let is_image = image_path
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| {
            ["png", "jpg", "jpeg"]
                .iter()
                .any(|e| value.eq_ignore_ascii_case(e))
        });
    if !image_path.is_file() || !is_image {
        return Err(format!(
            "Choose a PNG or JPEG image file: {}",
            image_path.display()
        ));
    }
    let size = std::fs::metadata(&image_path)
        .map_err(|error| format!("Could not read the image: {error}"))?
        .len();
    if size > crate::glass_docx::MAX_CREATE_IMAGE_BYTES as u64 {
        return Err("The image is larger than 8 MiB; resize it and try again".to_string());
    }
    std::fs::read(&image_path).map_err(|error| format!("Could not read the image: {error}"))
}

/// The response's transaction is the one that ran with the image bytes LEFT
/// OUT: a ledger row records that a picture went in and which one — the
/// receipt's step names its SHA-256 — not megabytes of pixels as JSON
/// numbers. Such a row cannot be replayed without the image, and says so
/// by being refused.
fn strip_image_bytes(transaction: &mut DocxTransaction) {
    for edit in &mut transaction.edits {
        if let DocxOperation::InsertImage { image, .. }
        | DocxOperation::ReplaceImage { image, .. }
        | DocxOperation::SetHeaderFooterImage { image, .. } = edit
        {
            image.bytes.clear();
        }
    }
}

/// Versions this process forked for a live editing session — the only files
/// an apply may overwrite — each with its undo history, whose saves are
/// bounded together (`glass_docx_history::MAX_BYTES`). Held here, not taken
/// from the wire, so no request can claim a file it did not create; a
/// restart forgets them, and the next edit forks a fresh version, which is
/// the safe direction to fail in.
fn working_versions() -> &'static Mutex<HashMap<PathBuf, WorkingHistory>> {
    static WORKING: OnceLock<Mutex<HashMap<PathBuf, WorkingHistory>>> = OnceLock::new();
    WORKING.get_or_init(Default::default)
}

fn lock_working_versions(
) -> Result<std::sync::MutexGuard<'static, HashMap<PathBuf, WorkingHistory>>, String> {
    working_versions()
        .lock()
        .map_err(|_| "GlassDocx working-version registry is poisoned".to_string())
}

/// Undo and redo for `path`, which was read as `content_hash`.
fn reader_history(path: &Path, content_hash: &str) -> DocxReaderHistory {
    working_versions()
        .lock()
        .ok()
        .and_then(|working| {
            working
                .get(path)
                .map(|history| history_of(history, content_hash))
        })
        .unwrap_or_default()
}

fn history_of(history: &WorkingHistory, content_hash: &str) -> DocxReaderHistory {
    DocxReaderHistory {
        can_undo: history.can_undo(),
        can_redo: history.can_redo(),
        save: history.holding(content_hash),
    }
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_docx_undo(
    request: GlassDocxUndoRequest,
) -> Result<GlassDocxHistoryResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        restore(
            &request.path,
            &request.expected_revision,
            HistoryStep::Undo {
                before: request.before,
            },
        )
    })
    .await
    .map_err(|error| format!("GlassDocx undo worker failed: {error}"))?
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn glass_docx_redo(
    request: GlassDocxRedoRequest,
) -> Result<GlassDocxHistoryResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        restore(&request.path, &request.expected_revision, HistoryStep::Redo)
    })
    .await
    .map_err(|error| format!("GlassDocx redo worker failed: {error}"))?
}

enum HistoryStep {
    Undo { before: Option<u64> },
    Redo,
}

/// Write an earlier (or, for redo, later) save of a working version back
/// into it. Only a version this process forked is ever written, and only
/// while it still holds exactly `expected`: the document the user opened,
/// and another program's save, are never touched.
fn restore(
    path: &str,
    expected: &DocxFileRevision,
    step: HistoryStep,
) -> Result<GlassDocxHistoryResponse, String> {
    let path = docx_path(path)?;
    let mut working = lock_working_versions()?;
    let history = working.get_mut(&path).ok_or(
        "this document is not a version the reader is editing in this session, so it \
         has no undo history; use Versions to go back",
    )?;
    let on_disk = std::fs::read(&path).map_err(|error| {
        format!(
            "Could not read DOCX source: {}",
            crate::utils::describe_read_error(&error)
        )
    })?;
    let from = crate::glass_docx::DocxRevision::of(&on_disk);
    if from.content_hash != expected.content_hash {
        return Err(
            "the document changed on disk since the reader last saved it; nothing was \
             written — reload it and retry"
                .to_string(),
        );
    }
    // Another program saved over the file and the reader reloaded it: that
    // save is where this step starts from.
    history.adopt(&on_disk);
    let moved = match &step {
        HistoryStep::Undo { before } => history.undo_target(*before),
        HistoryStep::Redo => history.redo_target(),
    }
    .and_then(|target| {
        save_working_version(&path, &on_disk, &history.save(target).bytes)?;
        history.move_to(target);
        Ok(())
    });
    // Trimmed on a refusal too: the save adopted above counts.
    trim_all(&mut working);
    moved?;
    let history = &working[&path];
    let restored = history.current();
    Ok(GlassDocxHistoryResponse {
        output_path: path.to_string_lossy().into_owned(),
        revision: file_revision(&path, &restored.bytes)?,
        from_revision: from,
        to_revision: restored.revision.clone(),
        history: history_of(history, &restored.revision.content_hash),
    })
}

/// Replace the working version with verified bytes — but only if the file
/// still holds exactly the bytes the transaction was composed against. The
/// core checked `base_revision` against what was read; this closes the gap
/// between that read and the write, so another program's save is never
/// silently overwritten.
fn save_working_version(path: &Path, read: &[u8], verified: &[u8]) -> Result<(), String> {
    let on_disk =
        std::fs::read(path).map_err(|error| format!("Could not re-read DOCX source: {error}"))?;
    if on_disk != read {
        return Err(
            "the document changed on disk while this edit was being applied; nothing was              written — reload it and retry"
                .to_string(),
        );
    }
    crate::utils::write_file_atomically(path, verified)
        .map_err(|error| format!("Could not save the working version: {error}"))
}

/// The opened document is never written: a verified result lands in the
/// next free `_vNN` sibling, or — in a live editing session — in the
/// working version this process forked earlier. No output path is accepted
/// from the wire.
fn apply(
    path: &str,
    transaction: DocxTransaction,
    save: DocxSaveMode,
) -> Result<GlassDocxApplyResponse, String> {
    let path = docx_path(path)?;
    if transaction.base_revision.is_none() {
        return Err(
            "glass_docx_apply requires base_revision — the revision glass_docx_open \
                    reported; reload the document and retry"
                .to_string(),
        );
    }
    let bytes = std::fs::read(&path).map_err(|error| {
        format!(
            "Could not read DOCX source: {}",
            crate::utils::describe_read_error(&error)
        )
    })?;
    let document = crate::glass_docx::DocxDocument::open(bytes.clone())?;
    apply_opened(path, bytes, document, transaction, save)
}

/// `apply` for a caller that already read and opened the file, with a
/// `base_revision` set: `bytes` are what was read, so a working version
/// changed since is never overwritten.
fn apply_opened(
    path: PathBuf,
    bytes: Vec<u8>,
    document: crate::glass_docx::DocxDocument,
    mut transaction: DocxTransaction,
    save: DocxSaveMode,
) -> Result<GlassDocxApplyResponse, String> {
    transaction.date.get_or_insert_with(crate::utils::now_iso);
    transaction.author.get_or_insert_with(host_author_name);
    let (written, receipt) = document.apply(&transaction)?;
    if !receipt.verification.passed {
        return Ok(GlassDocxApplyResponse {
            output_path: None,
            saved_in_place: false,
            revision: None,
            transaction,
            receipt,
        });
    }
    let mut saved_in_place = false;
    let output = match save {
        DocxSaveMode::NewVersion => write_next_version(&path, written.source_bytes())?,
        // Held across the write, so an undo cannot land between a save and
        // the history that records it.
        DocxSaveMode::WorkingVersion => {
            let mut working = lock_working_versions()?;
            let output = if let Some(history) = working.get_mut(&path) {
                save_working_version(&path, &bytes, written.source_bytes())?;
                history.record(&bytes, written.source_bytes().to_vec());
                saved_in_place = true;
                path
            } else {
                let forked = write_next_version(&path, written.source_bytes())?;
                working.insert(
                    forked.clone(),
                    WorkingHistory::forked(bytes, written.source_bytes().to_vec()),
                );
                forked
            };
            trim_all(&mut working);
            output
        }
    };
    let revision = file_revision(&output, written.source_bytes())?;
    Ok(GlassDocxApplyResponse {
        output_path: Some(output.to_string_lossy().into_owned()),
        saved_in_place,
        revision: Some(revision),
        transaction,
        receipt,
    })
}

/// Who a reader edit is attributed to in Word: the OS login name. Never
/// "You", and never "GlassWork" — that is the core's default for the agent,
/// and a human's comment must stay distinguishable from the agent's.
fn host_author_name() -> String {
    let login = if cfg!(windows) { "USERNAME" } else { "USER" };
    std::env::var(login)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "GlassWork user".to_string())
}

fn open_response(
    path: PathBuf,
    descriptor: DocxDescriptor,
    image_placements: Option<Vec<DocxImagePlacement>>,
    sections: Option<Vec<DocxSection>>,
    revision: DocxFileRevision,
) -> GlassDocxOpenResponse {
    GlassDocxOpenResponse {
        path: path.to_string_lossy().into_owned(),
        title: descriptor.title,
        format: descriptor.format,
        capabilities: descriptor.capabilities,
        limits: descriptor.limits,
        structure: descriptor.structure,
        paragraphs: descriptor.paragraphs,
        tables: descriptor.tables,
        images: descriptor.images,
        links: descriptor.links,
        comments: descriptor.comments,
        comment_thread_warning: descriptor.comment_thread_warning,
        tracked_changes: descriptor.tracked_changes,
        review_warnings: descriptor.review_warnings,
        paragraph_styles: descriptor.paragraph_styles,
        fonts: descriptor.fonts,
        limitations: descriptor.limitations,
        limitations_complete: descriptor.limitations_complete,
        image_placements,
        sections,
        history: reader_history(&path, &revision.content_hash),
        revision,
        reader_compatibility: DocxReaderCompatibility {
            renderer: "docx_preview_0_4".to_string(),
            pagination: "source_declared_breaks".to_string(),
            fidelity_warnings: vec![
                "Layout is rendered from WordprocessingML in the local webview; Microsoft Word may paginate differently when fonts or cached page breaks differ."
                    .to_string(),
                "Fields use their saved display values and are not recalculated by the reader."
                    .to_string(),
            ],
        },
        preferred_external_app: preferred_external_app(),
    }
}

fn read_document(path: &str) -> Result<crate::glass_docx::DocxDocument, String> {
    let path = docx_path(path)?;
    let bytes = std::fs::read(&path).map_err(|error| {
        format!(
            "Could not read DOCX source: {}",
            crate::utils::describe_read_error(&error)
        )
    })?;
    crate::glass_docx::DocxDocument::open(bytes)
}

fn docx_path(path: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(path.trim());
    let valid_extension = path
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| {
            value.eq_ignore_ascii_case("docx") || value.eq_ignore_ascii_case("docm")
        });
    if !path.is_file() || !valid_extension {
        return Err(format!("DOCX/DOCM file does not exist: {}", path.display()));
    }
    Ok(path)
}

fn file_status(path: &str, expected: &DocxFileRevision) -> Result<DocxFileStatus, String> {
    let path = PathBuf::from(path.trim());
    if !path.exists() {
        return Ok(DocxFileStatus {
            status: DocxFileStatusKind::Missing,
            current_revision: None,
        });
    }
    // An external replacement can preserve length and modification time.
    // Verify the bytes on focus just as we do before a write.
    let bytes = std::fs::read(&path).map_err(|error| {
        format!(
            "Could not read DOCX source: {}",
            crate::utils::describe_read_error(&error)
        )
    })?;
    let current = file_revision(&path, &bytes)?;
    Ok(DocxFileStatus {
        status: if current.content_hash == expected.content_hash {
            DocxFileStatusKind::Unchanged
        } else {
            DocxFileStatusKind::Changed
        },
        current_revision: Some(current),
    })
}

fn file_revision(path: &Path, bytes: &[u8]) -> Result<DocxFileRevision, String> {
    let metadata = std::fs::metadata(path)
        .map_err(|error| format!("Could not inspect DOCX revision: {error}"))?;
    Ok(DocxFileRevision {
        byte_size: metadata.len(),
        modified_millis: modified_millis(&metadata)?,
        content_hash: format!("{:x}", Sha256::digest(bytes)),
    })
}

fn modified_millis(metadata: &std::fs::Metadata) -> Result<u64, String> {
    metadata
        .modified()
        .map_err(|error| format!("Could not read DOCX modified time: {error}"))?
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(u128::from(u64::MAX)) as u64)
        .map_err(|error| format!("DOCX modified time predates the system epoch: {error}"))
}

fn open_in_word(path: &Path, (program, prefix_args): (String, Vec<String>)) -> Result<(), String> {
    std::process::Command::new(program)
        .args(prefix_args)
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("Could not open DOCX in Microsoft Word: {error}"))
}

fn preferred_external_app() -> Option<String> {
    #[cfg(target_os = "macos")]
    let available = {
        // Avoid a Launch Services subprocess for each document descriptor.
        // An explicit Open in Word request still checks the current installation.
        static WORD_AVAILABLE: OnceLock<bool> = OnceLock::new();
        *WORD_AVAILABLE.get_or_init(|| word_command().is_some())
    };
    #[cfg(not(target_os = "macos"))]
    let available = word_command().is_some();
    available.then(|| "Microsoft Word".to_string())
}

#[cfg(target_os = "macos")]
fn word_command() -> Option<(String, Vec<String>)> {
    let installed = std::process::Command::new("open")
        .args(["-Ra", "Microsoft Word"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .ok()?
        .success();
    installed.then(|| {
        (
            "open".to_string(),
            vec!["-a".to_string(), "Microsoft Word".to_string()],
        )
    })
}

#[cfg(target_os = "windows")]
fn word_command() -> Option<(String, Vec<String>)> {
    let roots = [
        std::env::var_os("ProgramFiles"),
        std::env::var_os("ProgramFiles(x86)"),
    ];
    let relative = [
        Path::new("Microsoft Office/root/Office16/WINWORD.EXE"),
        Path::new("Microsoft Office/Office16/WINWORD.EXE"),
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
fn word_command() -> Option<(String, Vec<String>)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A legacy binary file saved with a .docx name reaches the reader as
    /// the core's named refusal, not a zip error.
    #[test]
    fn a_compound_file_opens_to_the_named_refusal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy.docx");
        let mut bytes = vec![0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
        bytes.resize(512, 0);
        std::fs::write(&path, bytes).unwrap();
        let error = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(glass_docx_open(GlassDocxOpenRequest {
                path: path.to_string_lossy().into_owned(),
            }))
            .unwrap_err();
        assert!(
            error.contains("legacy binary file, such as a Word 97-2003 .doc"),
            "{error}"
        );
    }

    /// The host lifecycle a reader session lives through: open a real
    /// fixture, hold its revision, watch the file change underneath, and
    /// refuse to hand stale bytes to the layout adapter. Launching Word is
    /// the one step a test cannot take; `word_command` is exercised without
    /// spawning it.
    #[test]
    fn a_reader_session_survives_the_external_change_lifecycle() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memo.docx");
        let fixture =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/docx/report.docx");
        std::fs::copy(&fixture, &path).unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let opened = runtime
            .block_on(glass_docx_open(GlassDocxOpenRequest {
                path: path.to_string_lossy().into_owned(),
            }))
            .unwrap();
        assert_eq!(
            opened.title.as_deref(),
            Some("GlassDocx conformance report")
        );
        assert!(opened.capabilities.edits);
        assert_eq!(
            opened.revision.byte_size,
            std::fs::metadata(&path).unwrap().len()
        );
        let source = runtime
            .block_on(glass_docx_read_source(GlassDocxReadSourceRequest {
                path: path.to_string_lossy().into_owned(),
                expected_revision: opened.revision.clone(),
            }))
            .unwrap();
        let tauri::ipc::InvokeResponseBody::Raw(body) =
            tauri::ipc::IpcResponse::body(source).unwrap()
        else {
            panic!("the DOCX source crossed IPC as JSON, not as raw bytes");
        };
        assert!(
            body == std::fs::read(&path).unwrap(),
            "the response body is not the file's bytes"
        );

        // Word (or the agent) saves a new version over the file.
        let edited = crate::glass_docx::DocxDocument::open(std::fs::read(&path).unwrap())
            .unwrap()
            .apply(&crate::glass_docx::DocxTransaction {
                base_revision: None,
                track_changes: false,
                author: None,
                date: None,
                edits: vec![crate::glass_docx::DocxOperation::InsertParagraph {
                    after: None,
                    text: "Saved outside GlassWork.".to_string(),
                    style: None,
                }],
            })
            .unwrap()
            .0;
        std::fs::write(&path, edited.source_bytes()).unwrap();
        let status = runtime
            .block_on(glass_docx_file_status(GlassDocxFileStatusRequest {
                path: path.to_string_lossy().into_owned(),
                expected_revision: opened.revision.clone(),
            }))
            .unwrap();
        assert_eq!(status.status, DocxFileStatusKind::Changed);
        let current = status.current_revision.unwrap();
        assert_ne!(current.content_hash, opened.revision.content_hash);
        // The stale revision can no longer fetch bytes for rendering …
        let error = runtime
            .block_on(glass_docx_read_source(GlassDocxReadSourceRequest {
                path: path.to_string_lossy().into_owned(),
                expected_revision: opened.revision.clone(),
            }))
            .err()
            .expect("a changed file is refused");
        assert_eq!(
            error,
            "The DOCX changed outside GlassWork before rendering. Reload the document."
        );
        // … and a reload picks up the external version.
        let reopened = runtime
            .block_on(glass_docx_open(GlassDocxOpenRequest {
                path: path.to_string_lossy().into_owned(),
            }))
            .unwrap();
        assert_eq!(reopened.revision, current);
        assert!(reopened
            .paragraphs
            .iter()
            .any(|paragraph| paragraph.text == "Saved outside GlassWork."));

        std::fs::remove_file(&path).unwrap();
        let status = runtime
            .block_on(glass_docx_file_status(GlassDocxFileStatusRequest {
                path: path.to_string_lossy().into_owned(),
                expected_revision: reopened.revision,
            }))
            .unwrap();
        assert_eq!(status.status, DocxFileStatusKind::Missing);
        let error = runtime
            .block_on(glass_docx_open(GlassDocxOpenRequest {
                path: path.to_string_lossy().into_owned(),
            }))
            .unwrap_err();
        assert!(error.contains("does not exist"), "{error}");

        // Word detection never launches anything; on this platform it may
        // or may not be installed, and either answer is a real one.
        match word_command() {
            Some((program, _)) => assert!(!program.is_empty()),
            None => eprintln!("Microsoft Word is not installed on this machine"),
        }
    }

    fn fixture_copy(dir: &Path) -> PathBuf {
        let path = dir.join("memo.docx");
        let fixture =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/docx/report.docx");
        std::fs::copy(&fixture, &path).unwrap();
        path
    }

    fn text_anchor(text: &str) -> DocxAnchor {
        DocxAnchor {
            kind: "docx".to_string(),
            text_version: None,
            revision: None,
            part: "word/document.xml".to_string(),
            paragraph_id: None,
            run_start: None,
            run_end: None,
            bookmark: None,
            text: Some(text.to_string()),
        }
    }

    fn comment_transaction(
        base_revision: Option<crate::glass_docx::DocxRevision>,
    ) -> DocxTransaction {
        DocxTransaction {
            base_revision,
            track_changes: false,
            author: None,
            date: None,
            edits: vec![crate::glass_docx::DocxOperation::AddComment {
                anchor: text_anchor("Bookmarked terms paragraph."),
                text: "Check against the ledger.".to_string(),
            }],
        }
    }

    fn sha(path: &Path) -> String {
        format!("{:x}", Sha256::digest(std::fs::read(path).unwrap()))
    }

    #[test]
    fn saved_copy_and_word_snapshot_match_only_the_expected_revision() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("document.docx");
        let doc = crate::glass_docx::DocxDocument::create(&Default::default()).unwrap();
        std::fs::write(&path, doc.source_bytes()).unwrap();
        let request = GlassDocxReadSourceRequest {
            path: path.to_string_lossy().into_owned(),
            expected_revision: file_revision(&path, doc.source_bytes()).unwrap(),
        };
        let first = save_docx_copy(request.clone(), Some(dir.path().join("copy.docx"))).unwrap();
        let second = save_docx_copy(request.clone(), None).unwrap();
        assert_ne!(first, second);
        for copy in [first, second] {
            assert_eq!(std::fs::read(copy).unwrap(), doc.source_bytes());
        }
        std::fs::write(path, b"changed").unwrap();
        assert!(save_docx_copy(request, None).is_err());
    }

    #[test]
    fn apply_requires_a_base_revision_before_touching_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = fixture_copy(dir.path());
        let error = apply(
            &path.to_string_lossy(),
            comment_transaction(None),
            DocxSaveMode::NewVersion,
        )
        .unwrap_err();
        assert!(error.contains("requires base_revision"), "{error}");
        assert!(!dir.path().join("memo_v02.docx").exists());
    }

    #[test]
    fn apply_refuses_a_stale_base_revision_and_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = fixture_copy(dir.path());
        let current = crate::glass_docx::DocxDocument::open(std::fs::read(&path).unwrap())
            .unwrap()
            .revision()
            .clone();
        let stale = crate::glass_docx::DocxRevision {
            byte_size: current.byte_size + 1,
            content_hash: "stale".to_string(),
        };
        let error = apply(
            &path.to_string_lossy(),
            comment_transaction(Some(stale)),
            DocxSaveMode::NewVersion,
        )
        .unwrap_err();
        assert!(error.contains("stale"), "{error}");
        assert!(error.contains(&current.content_hash), "{error}");
        assert!(!dir.path().join("memo_v02.docx").exists());
    }

    /// The reader's comment lands in a `_vNN` sibling with the host's author
    /// stamped, and the ledger row (the applied transaction) replays to the
    /// same bytes.
    #[test]
    fn apply_writes_a_verified_version_beside_the_untouched_source() {
        let dir = tempfile::tempdir().unwrap();
        let path = fixture_copy(dir.path());
        let source_sha = sha(&path);
        let base = crate::glass_docx::DocxDocument::open(std::fs::read(&path).unwrap())
            .unwrap()
            .revision()
            .clone();
        let response = apply(
            &path.to_string_lossy(),
            comment_transaction(Some(base)),
            DocxSaveMode::NewVersion,
        )
        .unwrap();
        let output = dir.path().join("memo_v02.docx");
        assert_eq!(
            response.output_path.as_deref(),
            Some(&*output.to_string_lossy())
        );
        assert!(output.is_file());
        assert_eq!(sha(&path), source_sha, "the source must never be written");
        assert!(response.receipt.base_revision_guarded);
        assert!(response.receipt.verification.passed);
        let revision = response.revision.clone().unwrap();
        assert_eq!(
            revision.content_hash,
            response.receipt.output_revision.content_hash
        );
        assert_eq!(revision.content_hash, sha(&output));
        assert_eq!(
            response.transaction.author.as_deref(),
            Some(host_author_name().as_str())
        );
        assert!(response.transaction.date.is_some());

        let reopened =
            crate::glass_docx::DocxDocument::open(std::fs::read(&output).unwrap()).unwrap();
        let comment = reopened
            .descriptor()
            .comments
            .iter()
            .find(|comment| comment.text == "Check against the ledger.")
            .expect("the comment is in the saved file");
        assert_eq!(comment.author.as_deref(), Some(host_author_name().as_str()));

        // REPLAY: the applied transaction, not the one sent, is what the
        // ledger keeps — re-running it on the base bytes is byte-identical.
        let (replayed, _) = crate::glass_docx::DocxDocument::open(std::fs::read(&path).unwrap())
            .unwrap()
            .apply(&response.transaction)
            .unwrap();
        assert_eq!(
            replayed.revision().content_hash,
            response.receipt.output_revision.content_hash
        );
    }

    /// The reader's ledger row (`workbench.docx_applied`) holds the
    /// response's `transaction` and `receipt` as the command serialized
    /// them. That row must come back through the same request type the
    /// command reads — `DocxTransaction` denies unknown fields, so the
    /// camelCase copy the UI keeps could never replay (the trap this test
    /// pins: a row with `baseRevision` is refused by name).
    #[test]
    fn a_persisted_ledger_row_replays_through_the_apply_request() {
        let dir = tempfile::tempdir().unwrap();
        let path = fixture_copy(dir.path());
        let base = crate::glass_docx::DocxDocument::open(std::fs::read(&path).unwrap())
            .unwrap()
            .revision()
            .clone();
        let response = apply(
            &path.to_string_lossy(),
            comment_transaction(Some(base)),
            DocxSaveMode::NewVersion,
        )
        .unwrap();

        // What the frontend persists: the wire objects, keyed as the
        // `workbench.docx_applied` payload keys them.
        let row = serde_json::json!({
            "path": response.output_path,
            "transaction": serde_json::to_value(&response.transaction).unwrap(),
            "receipt": serde_json::to_value(&response.receipt).unwrap(),
            "versionId": "session:export:2",
        });
        assert_eq!(
            row["transaction"]["base_revision"]["content_hash"],
            response.receipt.base_revision.content_hash
        );
        assert_eq!(row["transaction"]["edits"][0]["op"], "add_comment");
        assert_eq!(row["receipt"]["base_revision_guarded"], true);

        let replay: GlassDocxApplyRequest = serde_json::from_value(serde_json::json!({
            "path": path.to_string_lossy(),
            "transaction": row["transaction"],
        }))
        .expect("the persisted transaction is the command's request shape");
        let (replayed, receipt) =
            crate::glass_docx::DocxDocument::open(std::fs::read(&path).unwrap())
                .unwrap()
                .apply(&replay.transaction)
                .unwrap();
        assert!(receipt.verification.passed);
        assert_eq!(
            replayed.revision().content_hash,
            response.receipt.output_revision.content_hash
        );

        let camel = serde_json::json!({
            "path": path.to_string_lossy(),
            "transaction": {
                "baseRevision": row["transaction"]["base_revision"],
                "trackChanges": false,
                "author": "user",
                "edits": [],
            },
        });
        let error = serde_json::from_value::<GlassDocxApplyRequest>(camel).unwrap_err();
        assert!(error.to_string().contains("baseRevision"), "{error}");
    }

    /// Verification fails when a step's post-state is not what the reopened
    /// document shows. Two rewrites of one paragraph in a single transaction
    /// are the cheapest way to make the core say so: the first step promises
    /// a text the second step then replaces.
    #[test]
    fn apply_writes_nothing_when_verification_fails() {
        let dir = tempfile::tempdir().unwrap();
        let path = fixture_copy(dir.path());
        let base = crate::glass_docx::DocxDocument::open(std::fs::read(&path).unwrap())
            .unwrap()
            .revision()
            .clone();
        let transaction = DocxTransaction {
            base_revision: Some(base),
            track_changes: false,
            author: None,
            date: None,
            edits: vec![
                crate::glass_docx::DocxOperation::SetParagraphText {
                    anchor: text_anchor("Bookmarked terms paragraph."),
                    text: "First rewrite.".to_string(),
                },
                crate::glass_docx::DocxOperation::SetParagraphText {
                    anchor: text_anchor("First rewrite."),
                    text: "Second rewrite.".to_string(),
                },
            ],
        };
        let response = apply(
            &path.to_string_lossy(),
            transaction,
            DocxSaveMode::NewVersion,
        )
        .unwrap();
        assert!(!response.receipt.verification.passed);
        assert!(!response.receipt.verification.checks_failed.is_empty());
        assert!(response.output_path.is_none());
        assert!(response.revision.is_none());
        assert!(!dir.path().join("memo_v02.docx").exists());
    }

    fn revision_of(path: &Path) -> crate::glass_docx::DocxRevision {
        crate::glass_docx::DocxDocument::open(std::fs::read(path).unwrap())
            .unwrap()
            .revision()
            .clone()
    }

    /// The autosave contract: the first edit forks `_v02`, the following
    /// edits are saved INTO it, and the document the user opened is never
    /// written at any point.
    #[test]
    fn a_working_version_forks_once_then_saves_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let source = fixture_copy(dir.path());
        let source_hash = sha(&source);

        let first = apply(
            &source.to_string_lossy(),
            comment_transaction(Some(revision_of(&source))),
            DocxSaveMode::WorkingVersion,
        )
        .unwrap();
        let working = PathBuf::from(first.output_path.clone().unwrap());
        assert_eq!(working, dir.path().join("memo_v02.docx"));
        assert!(!first.saved_in_place);

        let second = apply(
            &working.to_string_lossy(),
            comment_transaction(Some(revision_of(&working))),
            DocxSaveMode::WorkingVersion,
        )
        .unwrap();
        assert!(second.saved_in_place);
        assert_eq!(second.output_path.as_deref(), first.output_path.as_deref());
        assert!(!dir.path().join("memo_v03.docx").exists());
        // The bytes on disk are the verified output, not a partial write.
        assert_eq!(
            second.revision.unwrap().content_hash,
            second.receipt.output_revision.content_hash
        );
        assert_eq!(sha(&working), second.receipt.output_revision.content_hash);
        assert_eq!(sha(&source), source_hash);
    }

    /// Only a file this process forked may be overwritten. A `_vNN` that was
    /// already on disk — someone's real document — forks like any source.
    #[test]
    fn a_version_this_session_did_not_fork_is_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let source = fixture_copy(dir.path());
        let existing = dir.path().join("memo_v02.docx");
        std::fs::copy(&source, &existing).unwrap();
        let existing_hash = sha(&existing);

        let response = apply(
            &existing.to_string_lossy(),
            comment_transaction(Some(revision_of(&existing))),
            DocxSaveMode::WorkingVersion,
        )
        .unwrap();
        assert!(!response.saved_in_place);
        assert_eq!(
            PathBuf::from(response.output_path.unwrap()),
            dir.path().join("memo_v03.docx")
        );
        assert_eq!(sha(&existing), existing_hash);
    }

    /// Another program saving over the working version between edits is a
    /// stale revision like any other: refused, and its bytes survive.
    #[test]
    fn an_external_save_over_the_working_version_is_not_clobbered() {
        let dir = tempfile::tempdir().unwrap();
        let source = fixture_copy(dir.path());
        let first = apply(
            &source.to_string_lossy(),
            comment_transaction(Some(revision_of(&source))),
            DocxSaveMode::WorkingVersion,
        )
        .unwrap();
        let working = PathBuf::from(first.output_path.unwrap());
        let composed_against = revision_of(&working);
        // "Word" saves different content over it.
        std::fs::copy(&source, &working).unwrap();
        let external_hash = sha(&working);

        let error = apply(
            &working.to_string_lossy(),
            comment_transaction(Some(composed_against)),
            DocxSaveMode::WorkingVersion,
        )
        .unwrap_err();
        assert!(error.contains("transaction refused"), "{error}");
        assert_eq!(sha(&working), external_hash);
    }

    /// The default stays a version per edit, even on a forked file: agents
    /// and replayed ledger rows never opt in by accident.
    #[test]
    fn new_version_mode_never_saves_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let source = fixture_copy(dir.path());
        let first = apply(
            &source.to_string_lossy(),
            comment_transaction(Some(revision_of(&source))),
            DocxSaveMode::WorkingVersion,
        )
        .unwrap();
        let working = PathBuf::from(first.output_path.unwrap());
        let response = apply(
            &working.to_string_lossy(),
            comment_transaction(Some(revision_of(&working))),
            DocxSaveMode::NewVersion,
        )
        .unwrap();
        assert!(!response.saved_in_place);
        assert_eq!(
            PathBuf::from(response.output_path.unwrap()),
            dir.path().join("memo_v03.docx")
        );
        let replayed: GlassDocxApplyRequest = serde_json::from_value(serde_json::json!({
            "path": "memo.docx",
            "transaction": { "edits": [] },
        }))
        .unwrap();
        assert_eq!(replayed.save, DocxSaveMode::NewVersion);
    }

    /// An image is named by path, lands in the document with its exact
    /// bytes, and its pixels stay out of what the ledger will record.
    #[test]
    fn an_image_is_read_by_the_host_and_its_bytes_stay_out_of_the_ledger() {
        let dir = tempfile::tempdir().unwrap();
        let source = fixture_copy(dir.path());
        let image_path = dir.path().join("chart.png");
        let mut encoded = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(120, 60)
            .write_to(&mut encoded, image::ImageFormat::Png)
            .unwrap();
        std::fs::write(&image_path, encoded.get_ref()).unwrap();

        let request = |image_path: &Path| GlassDocxInsertImageRequest {
            path: source.to_string_lossy().into_owned(),
            base_revision: revision_of(&source),
            after: None,
            before: None,
            image_path: image_path.to_string_lossy().into_owned(),
            alt_text: "Quarterly chart".to_string(),
            track_changes: false,
            save: DocxSaveMode::WorkingVersion,
        };
        let response = insert_image(request(&image_path)).unwrap();
        let output = PathBuf::from(response.output_path.unwrap());
        let saved = crate::glass_docx::DocxDocument::open(std::fs::read(&output).unwrap()).unwrap();
        assert!(saved
            .descriptor()
            .images
            .iter()
            .any(|image| image.content_hash == sha(&image_path)));
        assert!(response.receipt.steps[0].detail.contains(&sha(&image_path)));
        let ledger = serde_json::to_string(&response.transaction).unwrap();
        assert!(ledger.contains(r#""bytes":[]"#), "{ledger}");
        assert!(
            ledger.len() < 2_000,
            "the ledger row carries pixels: {} bytes",
            ledger.len()
        );

        let text = dir.path().join("notes.txt");
        std::fs::write(&text, "not an image").unwrap();
        assert!(insert_image(request(&text))
            .unwrap_err()
            .contains("PNG or JPEG"));
        let disguised = dir.path().join("fake.png");
        std::fs::write(&disguised, "not an image").unwrap();
        assert!(insert_image(request(&disguised))
            .unwrap_err()
            .contains("PNG and JPEG"));
        // Asked to track, the host passes it through and the picture is
        // the author's insertion, never saved untracked.
        let tracked = GlassDocxInsertImageRequest {
            track_changes: true,
            ..request(&image_path)
        };
        let response = insert_image(tracked).unwrap();
        assert!(response.receipt.verification.passed);
        assert!(response.receipt.steps[0].tracked);
        assert!(response.transaction.track_changes);
    }

    /// Insert > Pictures with the caret at the start of report.docx's
    /// header line: the picture goes above the line, in the header part,
    /// scaled to a header's height as a logo is.
    #[test]
    fn a_picture_placed_before_a_header_line_is_a_header_picture_one_inch_tall() {
        let dir = tempfile::tempdir().unwrap();
        let source = fixture_copy(dir.path());
        // 200 x 400 px: 3000 x 6000 twips at its natural size.
        let image_path = dir.path().join("crest.png");
        let mut encoded = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(200, 400)
            .write_to(&mut encoded, image::ImageFormat::Png)
            .unwrap();
        std::fs::write(&image_path, encoded.get_ref()).unwrap();
        let header = crate::glass_docx::DocxDocument::open(std::fs::read(&source).unwrap())
            .unwrap()
            .descriptor()
            .paragraphs
            .iter()
            .find(|paragraph| paragraph.anchor.part == "word/header1.xml")
            .expect("report.docx has a header line")
            .anchor
            .clone();
        let response = insert_image(GlassDocxInsertImageRequest {
            path: source.to_string_lossy().into_owned(),
            base_revision: revision_of(&source),
            after: None,
            before: Some(header),
            image_path: image_path.to_string_lossy().into_owned(),
            alt_text: "Crest".to_string(),
            track_changes: false,
            save: DocxSaveMode::NewVersion,
        })
        .unwrap();
        assert!(
            response.receipt.verification.passed,
            "{:?}",
            response.receipt
        );
        assert_eq!(response.receipt.steps[0].part, "word/header1.xml");
        let output = PathBuf::from(response.output_path.unwrap());
        let saved = crate::glass_docx::DocxDocument::open(std::fs::read(&output).unwrap()).unwrap();
        let texts: Vec<&str> = saved
            .descriptor()
            .paragraphs
            .iter()
            .filter(|paragraph| paragraph.anchor.part == "word/header1.xml")
            .map(|paragraph| paragraph.text.as_str())
            .collect();
        assert_eq!(texts, ["", "GlassDocx corpus — header"]);
        let picture = saved
            .image_placements()
            .unwrap()
            .placements
            .into_iter()
            .find(|placement| placement.anchor.part == "word/header1.xml")
            .expect("the picture is in the header");
        let size = picture.geometry.edit_size_twips.unwrap();
        assert_eq!((size.width_twips, size.height_twips), (720, 1440));
    }

    /// Change picture on report.docx's figure: the new picture keeps the old
    /// one's width and takes its own shape, lands with its exact bytes, and
    /// the ledger row names it by hash without carrying its pixels — so
    /// replaying that row is refused, never saved without a picture.
    #[test]
    fn replace_image_writes_a_verified_version_and_keeps_pixels_out_of_the_ledger() {
        let dir = tempfile::tempdir().unwrap();
        let source = fixture_copy(dir.path());
        let image_path = dir.path().join("photo.png");
        let mut encoded = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(120, 60, image::Rgb([30, 90, 160]))
            .write_to(&mut encoded, image::ImageFormat::Png)
            .unwrap();
        std::fs::write(&image_path, encoded.get_ref()).unwrap();
        let opened = runtime_open(&source);
        let figure = opened
            .image_placements
            .as_ref()
            .expect("report.docx's pictures are readable")
            .iter()
            .find(|placement| placement.paragraph_image_only)
            .expect("report.docx has a picture alone in its paragraph")
            .clone();
        let width = figure
            .geometry
            .edit_size_twips
            .as_ref()
            .unwrap()
            .width_twips;

        let request = |anchor: DocxAnchor| GlassDocxReplaceImageRequest {
            path: source.to_string_lossy().into_owned(),
            base_revision: revision_of(&source),
            anchor,
            placement_index: figure.placement_index,
            image_path: image_path.to_string_lossy().into_owned(),
            alt_text: "Regional revenue".to_string(),
            track_changes: false,
            save: DocxSaveMode::NewVersion,
        };
        let response = replace_image(request(figure.anchor.clone())).unwrap();
        assert!(response.receipt.verification.passed);
        let output = PathBuf::from(response.output_path.as_deref().unwrap());
        let saved = crate::glass_docx::DocxDocument::open(std::fs::read(&output).unwrap()).unwrap();
        let placement = saved
            .image_placements()
            .unwrap()
            .placements
            .into_iter()
            .find(|placement| placement.paragraph_ordinal == figure.paragraph_ordinal)
            .unwrap();
        assert_eq!(
            placement.media.as_ref().unwrap().content_hash,
            sha(&image_path)
        );
        assert_eq!(placement.alt_text.as_deref(), Some("Regional revenue"));
        let size = placement.geometry.edit_size_twips.unwrap();
        assert_eq!((size.width_twips, size.height_twips), (width, width / 2));
        assert!(response.receipt.steps[0].detail.contains(&sha(&image_path)));

        let ledger = serde_json::to_string(&response.transaction).unwrap();
        assert!(ledger.contains(r#""op":"replace_image""#), "{ledger}");
        assert!(ledger.contains(r#""bytes":[]"#), "{ledger}");
        assert!(
            ledger.len() < 2_000,
            "the ledger row carries pixels: {} bytes",
            ledger.len()
        );
        let replay = crate::glass_docx::DocxDocument::open(std::fs::read(&source).unwrap())
            .unwrap()
            .apply(&response.transaction)
            .unwrap_err();
        assert!(replay.contains("PNG/JPEG"), "{replay}");

        // Re-resolved against the file as it is: a paragraph that holds no
        // picture there is refused before the image is even read …
        let text = opened
            .paragraphs
            .iter()
            .find(|paragraph| paragraph.text == "Bookmarked terms paragraph.")
            .unwrap();
        assert!(replace_image(request(text.anchor.clone()))
            .unwrap_err()
            .contains("is not in that paragraph"));
        // … and Track Changes on records the swap as the author's deletion
        // and insertion.
        let tracked = GlassDocxReplaceImageRequest {
            track_changes: true,
            ..request(figure.anchor.clone())
        };
        let response = replace_image(tracked).unwrap();
        assert!(response.receipt.verification.passed);
        assert!(response.receipt.steps[0].tracked);
        assert!(response.receipt.steps[0]
            .detail
            .contains("old picture deleted and new one inserted"));
    }

    /// Change picture on drawings.docx's floating picture, which shares its
    /// paragraph with text: swapped by placement index inside its own
    /// frame, so it keeps its position and the text beside it. An index
    /// that names another paragraph's picture on disk is refused before
    /// the image file is read.
    #[test]
    fn replace_image_swaps_a_floating_picture_beside_text_by_placement_index() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("drawings.docx");
        std::fs::copy(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/docx/drawings.docx"),
            &source,
        )
        .unwrap();
        let image_path = dir.path().join("logo.png");
        let mut encoded = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(40, 20, image::Rgb([200, 40, 40]))
            .write_to(&mut encoded, image::ImageFormat::Png)
            .unwrap();
        std::fs::write(&image_path, encoded.get_ref()).unwrap();
        let opened = runtime_open(&source);
        let placements = opened.image_placements.clone().unwrap();
        let floating = placements
            .iter()
            .find(|placement| {
                placement.kind == crate::glass_docx::DocxImagePlacementKind::Floating
                    && !placement.paragraph_image_only
            })
            .expect("drawings.docx has a floating picture beside text")
            .clone();
        let text_before = opened
            .paragraphs
            .iter()
            .find(|paragraph| paragraph.ordinal == floating.paragraph_ordinal)
            .unwrap()
            .text
            .clone();
        let request = |placement_index: usize, image_path: &Path| GlassDocxReplaceImageRequest {
            path: source.to_string_lossy().into_owned(),
            base_revision: revision_of(&source),
            anchor: floating.anchor.clone(),
            placement_index,
            image_path: image_path.to_string_lossy().into_owned(),
            alt_text: "Red logo".to_string(),
            track_changes: false,
            save: DocxSaveMode::NewVersion,
        };

        let other = placements
            .iter()
            .find(|placement| placement.paragraph_ordinal != floating.paragraph_ordinal)
            .unwrap();
        let missing = dir.path().join("not-there.png");
        assert!(replace_image(request(other.placement_index, &missing))
            .unwrap_err()
            .contains("is not in that paragraph"));

        let response = replace_image(request(floating.placement_index, &image_path)).unwrap();
        assert!(response.receipt.verification.passed);
        let ledger = serde_json::to_string(&response.transaction).unwrap();
        assert!(
            ledger.contains(&format!(
                r#""placement_index":{}"#,
                floating.placement_index
            )),
            "{ledger}"
        );
        let output = PathBuf::from(response.output_path.as_deref().unwrap());
        let saved = runtime_open(&output);
        let changed = &saved.image_placements.unwrap()[floating.placement_index];
        assert_eq!(changed.paragraph_ordinal, floating.paragraph_ordinal);
        assert_eq!(
            changed.media.as_ref().unwrap().content_hash,
            sha(&image_path)
        );
        assert_eq!(
            changed.kind,
            crate::glass_docx::DocxImagePlacementKind::Floating
        );
        assert_eq!(changed.position, floating.position);
        assert_eq!(changed.alt_text.as_deref(), Some("Red logo"));
        let text_after = &saved
            .paragraphs
            .iter()
            .find(|paragraph| paragraph.ordinal == floating.paragraph_ordinal)
            .unwrap()
            .text;
        assert_eq!(text_after, &text_before);
    }

    fn runtime_open(path: &Path) -> GlassDocxOpenResponse {
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(glass_docx_open(GlassDocxOpenRequest {
                path: path.to_string_lossy().into_owned(),
            }))
            .unwrap()
    }

    /// The reader is told each section's slots, and a logo it names by
    /// FILE lands in the slot it chose: section 2's first-page header of
    /// sections.docx, which it inherited until now, becomes its own part
    /// holding the picture at a header's height. The ledger keeps no pixels.
    #[test]
    fn a_header_logo_is_read_by_the_host_sized_to_the_header_and_kept_out_of_the_ledger() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("sections.docx");
        std::fs::copy(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/docx/sections.docx"),
            &source,
        )
        .unwrap();
        let opened = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(glass_docx_open(GlassDocxOpenRequest {
                path: source.to_string_lossy().into_owned(),
            }))
            .unwrap();
        let sections = opened
            .sections
            .expect("sections.docx has readable sections");
        assert_eq!(sections.len(), 3);
        let first = &sections[1].headers[1];
        assert_eq!(first.variant, DocxHeaderFooterVariant::First);
        assert_eq!((first.shown, first.inherited_from), (false, Some(0)));

        // 200 x 400 px: 3000 x 6000 twips at its natural size.
        let image_path = dir.path().join("crest.png");
        let mut encoded = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(200, 400)
            .write_to(&mut encoded, image::ImageFormat::Png)
            .unwrap();
        std::fs::write(&image_path, encoded.get_ref()).unwrap();
        let request = |image_path: &Path| GlassDocxSetHeaderFooterImageRequest {
            path: source.to_string_lossy().into_owned(),
            base_revision: revision_of(&source),
            kind: DocxHeaderFooterKind::Header,
            variant: DocxHeaderFooterVariant::First,
            section: Some(1),
            image_path: image_path.to_string_lossy().into_owned(),
            alt_text: "Crest".to_string(),
            track_changes: false,
            save: DocxSaveMode::NewVersion,
        };
        let response = set_header_footer_image(request(&image_path)).unwrap();
        let output = PathBuf::from(response.output_path.unwrap());
        let saved = crate::glass_docx::DocxDocument::open(std::fs::read(&output).unwrap()).unwrap();
        let slot = &saved.sections().unwrap()[1].headers[1];
        assert!(slot.shown && slot.inherited_from.is_none() && slot.replaceable);
        let part = slot.part.clone().unwrap();
        let logo = saved
            .image_placements()
            .unwrap()
            .placements
            .into_iter()
            .find(|placement| placement.anchor.part == part)
            .expect("the logo is in the new part");
        assert_eq!(logo.media.unwrap().content_hash, sha(&image_path));
        assert_eq!(logo.alt_text.as_deref(), Some("Crest"));
        let size = logo.geometry.edit_size_twips.unwrap();
        assert_eq!((size.width_twips, size.height_twips), (720, 1440));
        let ledger = serde_json::to_string(&response.transaction).unwrap();
        assert!(ledger.contains(r#""bytes":[]"#), "{ledger}");
        assert!(
            ledger.contains(r#""section":1"#) && ledger.contains(r#""variant":"first""#),
            "{ledger}"
        );

        let text = dir.path().join("notes.txt");
        std::fs::write(&text, "not an image").unwrap();
        assert!(set_header_footer_image(request(&text))
            .unwrap_err()
            .contains("PNG or JPEG"));
    }

    /// Every operation that carries a picture leaves the ledger without its
    /// pixels, a header logo included.
    #[test]
    fn every_picture_operation_leaves_its_bytes_out_of_the_ledger() {
        use crate::glass_docx::{DocxImageFormat, DocxImageSpec};
        let image = DocxImageSpec {
            bytes: vec![1, 2, 3],
            format: DocxImageFormat::Png,
            width_twips: 1440,
            height_twips: 720,
            alt_text: "Logo".into(),
        };
        let mut transaction = DocxTransaction {
            base_revision: None,
            author: None,
            date: None,
            track_changes: false,
            edits: vec![
                DocxOperation::InsertImage {
                    after: None,
                    before: None,
                    image: image.clone(),
                },
                DocxOperation::SetHeaderFooterImage {
                    kind: DocxHeaderFooterKind::Header,
                    variant: DocxHeaderFooterVariant::Default,
                    section: None,
                    image,
                },
            ],
        };
        strip_image_bytes(&mut transaction);
        let ledger = serde_json::to_value(&transaction).unwrap();
        for edit in ledger["edits"].as_array().unwrap() {
            assert_eq!(edit["image"]["bytes"], serde_json::json!([]), "{edit}");
        }
    }

    #[test]
    fn host_author_name_is_neither_the_agent_nor_a_pronoun() {
        let name = host_author_name();
        assert!(!name.is_empty());
        assert_ne!(name, "GlassWork");
        assert_ne!(name, "You");
    }

    #[test]
    fn file_status_detects_external_changes_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("source.docx");
        std::fs::write(&path, b"original").unwrap();
        let revision = file_revision(&path, b"original").unwrap();
        assert_eq!(
            file_status(&path.to_string_lossy(), &revision)
                .unwrap()
                .status,
            DocxFileStatusKind::Unchanged
        );
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        std::fs::write(&path, b"replaced").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        assert_eq!(
            file_status(&path.to_string_lossy(), &revision)
                .unwrap()
                .status,
            DocxFileStatusKind::Changed
        );
        std::fs::write(&path, b"changed outside GlassWork").unwrap();
        assert_eq!(
            file_status(&path.to_string_lossy(), &revision)
                .unwrap()
                .status,
            DocxFileStatusKind::Changed
        );
        std::fs::remove_file(&path).unwrap();
        assert_eq!(
            file_status(&path.to_string_lossy(), &revision)
                .unwrap()
                .status,
            DocxFileStatusKind::Missing
        );
    }

    /// The Workbench's earlier-version recovery probes every reader's
    /// candidates (docx, PDF, deck) through this status with a zero revision
    /// (`documentFileOnDisk` in ArtifactModeHost.tsx), so it must answer by
    /// existence for any extension: `missing` only when no file is there.
    #[test]
    fn file_status_is_an_existence_probe_for_any_extension() {
        let dir = tempfile::tempdir().unwrap();
        let zero = DocxFileRevision {
            byte_size: 0,
            modified_millis: 0,
            content_hash: String::new(),
        };
        for name in ["report.pdf", "board.pptx"] {
            let path = dir.path().join(name);
            let probe = || file_status(&path.to_string_lossy(), &zero).unwrap().status;
            assert_eq!(probe(), DocxFileStatusKind::Missing, "{name} absent");
            std::fs::write(&path, b"bytes on disk").unwrap();
            assert_ne!(probe(), DocxFileStatusKind::Missing, "{name} present");
        }
    }

    /// Enter inside "Bookmarked terms paragraph." (and whatever was typed
    /// after it), as the reader sends it.
    fn split_transaction(path: &Path) -> DocxTransaction {
        let document = crate::glass_docx::DocxDocument::open(std::fs::read(path).unwrap()).unwrap();
        let paragraph = document
            .descriptor()
            .paragraphs
            .iter()
            .find(|paragraph| paragraph.text.starts_with("Bookmarked terms paragraph."))
            .unwrap();
        DocxTransaction {
            base_revision: Some(document.revision().clone()),
            track_changes: false,
            author: None,
            date: None,
            edits: vec![crate::glass_docx::DocxOperation::SplitParagraph {
                anchor: paragraph.anchor.clone(),
                offset: "Bookmarked".len(),
            }],
        }
    }

    /// Typing at the end of "Bookmarked terms paragraph." (`remove`: taking
    /// the last `text` typed there back), as the reader's inline edits send it.
    fn typing_transaction(path: &Path, text: &str, remove: bool) -> DocxTransaction {
        let document = crate::glass_docx::DocxDocument::open(std::fs::read(path).unwrap()).unwrap();
        let paragraph = document
            .descriptor()
            .paragraphs
            .iter()
            .find(|paragraph| paragraph.text.starts_with("Bookmarked terms paragraph."))
            .unwrap();
        let end = paragraph.text.chars().count();
        let edit = if remove {
            crate::glass_docx::DocxOperation::ReplaceTextRange {
                anchor: paragraph.anchor.clone(),
                start: end - text.chars().count(),
                end,
                expected_text: text.to_string(),
                text: String::new(),
            }
        } else {
            crate::glass_docx::DocxOperation::InsertText {
                anchor: paragraph.anchor.clone(),
                offset: end,
                text: text.to_string(),
                after_objects: None,
            }
        };
        DocxTransaction {
            base_revision: Some(document.revision().clone()),
            track_changes: false,
            author: None,
            date: None,
            edits: vec![edit],
        }
    }

    /// Undo and redo for `path` as `glass_docx_open` answers them.
    fn history(path: &Path) -> DocxReaderHistory {
        reader_history(path, &sha(path))
    }

    fn step(path: &Path, step: HistoryStep) -> Result<GlassDocxHistoryResponse, String> {
        let expected = file_revision(path, &std::fs::read(path).unwrap()).unwrap();
        restore(&path.to_string_lossy(), &expected, step)
    }

    fn undo(path: &Path) -> Result<GlassDocxHistoryResponse, String> {
        step(path, HistoryStep::Undo { before: None })
    }

    fn paragraph_count(path: &Path) -> usize {
        crate::glass_docx::DocxDocument::open(std::fs::read(path).unwrap())
            .unwrap()
            .descriptor()
            .paragraphs
            .len()
    }

    /// Undo writes the working version's bytes before the latest save back,
    /// byte for byte; redo writes the save back; and undo past the fork
    /// puts the opened document's content into the working version — the
    /// opened document itself is never written.
    #[test]
    fn undo_and_redo_restore_a_working_versions_saves_byte_for_byte() {
        let dir = tempfile::tempdir().unwrap();
        let source = fixture_copy(dir.path());
        let source_hash = sha(&source);
        let paragraphs = paragraph_count(&source);

        let first = apply(
            &source.to_string_lossy(),
            comment_transaction(Some(revision_of(&source))),
            DocxSaveMode::WorkingVersion,
        )
        .unwrap();
        let working = PathBuf::from(first.output_path.unwrap());
        let first_save = history(&working).save;
        assert!(first_save.is_some());
        assert_eq!(
            history(&working),
            DocxReaderHistory {
                can_undo: true,
                can_redo: false,
                save: first_save,
            }
        );
        let split = apply(
            &working.to_string_lossy(),
            split_transaction(&working),
            DocxSaveMode::WorkingVersion,
        )
        .unwrap();
        assert!(split.saved_in_place);
        assert_eq!(paragraph_count(&working), paragraphs + 1);

        let undone = undo(&working).unwrap();
        assert_eq!(undone.output_path, working.to_string_lossy());
        assert_eq!(undone.from_revision, split.receipt.output_revision);
        assert_eq!(undone.to_revision, first.receipt.output_revision);
        assert_eq!(sha(&working), first.receipt.output_revision.content_hash);
        assert_eq!(undone.revision.content_hash, sha(&working));
        assert_eq!(paragraph_count(&working), paragraphs);
        // Undone to the first save: the same save, by id, as before.
        assert_eq!(
            undone.history,
            DocxReaderHistory {
                can_undo: true,
                can_redo: true,
                save: first_save,
            }
        );

        let redone = step(&working, HistoryStep::Redo).unwrap();
        assert_eq!(redone.to_revision, split.receipt.output_revision);
        assert_eq!(sha(&working), split.receipt.output_revision.content_hash);
        assert!(!redone.history.can_redo);

        undo(&working).unwrap();
        let past_fork = undo(&working).unwrap();
        assert_eq!(past_fork.to_revision, first.receipt.base_revision);
        assert_eq!(sha(&working), source_hash);
        assert!(!past_fork.history.can_undo);
        assert_eq!(history(&working), past_fork.history);
        assert!(history(&working).can_redo);
        let error = undo(&working).unwrap_err();
        assert!(error.contains("nothing further to undo"), "{error}");
        assert_eq!(sha(&source), source_hash);
        assert_eq!(history(&source), DocxReaderHistory::default());

        // An edit after an undo is saved in place, and forgets redo.
        let again = apply(
            &working.to_string_lossy(),
            comment_transaction(Some(revision_of(&working))),
            DocxSaveMode::WorkingVersion,
        )
        .unwrap();
        assert!(again.saved_in_place);
        assert!(!history(&working).can_redo);
        assert!(step(&working, HistoryStep::Redo)
            .unwrap_err()
            .contains("nothing to redo"));
        assert!(!dir.path().join("memo_v03.docx").exists());
    }

    /// The browser undid the typing it saved since the pages were drawn:
    /// undo names the save the pages were drawn from and lands on the save
    /// before it in one step; redo walks forward through all of them. The
    /// core writes the drawn save's bytes again when the typing is taken
    /// back, so only the save's id, not its hash, says which save it is.
    #[test]
    fn undo_before_the_drawn_save_skips_the_saves_after_it() {
        let dir = tempfile::tempdir().unwrap();
        let source = fixture_copy(dir.path());
        let drawn = apply(
            &source.to_string_lossy(),
            typing_transaction(&source, " one", false),
            DocxSaveMode::WorkingVersion,
        )
        .unwrap();
        let working = PathBuf::from(drawn.output_path.clone().unwrap());
        // The pages are drawn from this save.
        let drawn_save = history(&working).save;
        let typed = apply(
            &working.to_string_lossy(),
            typing_transaction(&working, " xyz", false),
            DocxSaveMode::WorkingVersion,
        )
        .unwrap();
        let untyped = apply(
            &working.to_string_lossy(),
            typing_transaction(&working, " xyz", true),
            DocxSaveMode::WorkingVersion,
        )
        .unwrap();
        assert_eq!(
            untyped.receipt.output_revision, drawn.receipt.output_revision,
            "the core no longer repeats a save's bytes when typing is taken back"
        );
        assert_ne!(history(&working).save, drawn_save);

        let undone = step(&working, HistoryStep::Undo { before: drawn_save }).unwrap();
        assert_eq!(undone.from_revision, untyped.receipt.output_revision);
        assert_eq!(undone.to_revision, drawn.receipt.base_revision);
        assert_eq!(sha(&working), sha(&source));
        for expected in [&drawn, &typed, &untyped] {
            let redone = step(&working, HistoryStep::Redo).unwrap();
            assert_eq!(redone.to_revision, expected.receipt.output_revision);
        }
        let error = step(
            &working,
            HistoryStep::Undo {
                before: Some(u64::MAX),
            },
        )
        .unwrap_err();
        assert!(
            error.contains("no longer in this document's undo history"),
            "{error}"
        );
        assert_eq!(sha(&working), untyped.receipt.output_revision.content_hash);
    }

    /// Undo writes only a version this process forked, and only while it
    /// holds exactly what the reader last saw.
    #[test]
    fn undo_refuses_a_file_it_did_not_fork_and_a_stale_revision() {
        let dir = tempfile::tempdir().unwrap();
        let source = fixture_copy(dir.path());
        let source_hash = sha(&source);
        let error = undo(&source).unwrap_err();
        assert!(
            error.contains("not a version the reader is editing"),
            "{error}"
        );
        let error = step(&source, HistoryStep::Redo).unwrap_err();
        assert!(
            error.contains("not a version the reader is editing"),
            "{error}"
        );
        assert_eq!(sha(&source), source_hash);

        let first = apply(
            &source.to_string_lossy(),
            comment_transaction(Some(revision_of(&source))),
            DocxSaveMode::WorkingVersion,
        )
        .unwrap();
        let working = PathBuf::from(first.output_path.unwrap());
        let stale = file_revision(&source, &std::fs::read(&source).unwrap()).unwrap();
        let error = restore(
            &working.to_string_lossy(),
            &stale,
            HistoryStep::Undo { before: None },
        )
        .unwrap_err();
        assert!(error.contains("changed on disk"), "{error}");
        assert_eq!(sha(&working), first.receipt.output_revision.content_hash);

        // "Word" saves over the working version. The reader still holding
        // the old revision is refused; once it reloads, undo steps back
        // from Word's save to the reader's.
        let held = file_revision(&working, &std::fs::read(&working).unwrap()).unwrap();
        let theirs = dir.path().join("theirs.docx");
        apply(
            &source.to_string_lossy(),
            split_transaction(&source),
            DocxSaveMode::NewVersion,
        )
        .map(|response| std::fs::rename(response.output_path.unwrap(), &theirs).unwrap())
        .unwrap();
        std::fs::copy(&theirs, &working).unwrap();
        let external = sha(&working);
        let error = restore(
            &working.to_string_lossy(),
            &held,
            HistoryStep::Undo { before: None },
        )
        .unwrap_err();
        assert!(error.contains("changed on disk"), "{error}");
        assert_eq!(sha(&working), external);
        let undone = undo(&working).unwrap();
        assert_eq!(undone.from_revision.content_hash, external);
        assert_eq!(undone.to_revision, first.receipt.output_revision);
        let redone = step(&working, HistoryStep::Redo).unwrap();
        assert_eq!(redone.to_revision.content_hash, external);
        assert_eq!(sha(&source), source_hash);
    }

    /// Ledger replay for undo rows: the frontend records
    /// `workbench.docx_undo` / `workbench.docx_redo` with the response's
    /// `from_revision` and `to_revision`. An undo writes no new content, so
    /// its row replays by naming a revision an EARLIER row produced (an
    /// applied row's `receipt.output_revision`) or started from (the first
    /// row's `receipt.base_revision`): replaying the rows before it through
    /// the core reproduces exactly the bytes the undo wrote. The exception
    /// is another program's save the reader reloaded, which no row produced
    /// (`undo_refuses_a_file_it_did_not_fork_and_a_stale_revision`): a row
    /// naming it gives only its hash.
    #[test]
    fn an_undo_row_names_bytes_an_earlier_ledger_row_replays_to() {
        let dir = tempfile::tempdir().unwrap();
        let source = fixture_copy(dir.path());
        let applied = apply(
            &source.to_string_lossy(),
            comment_transaction(Some(revision_of(&source))),
            DocxSaveMode::WorkingVersion,
        )
        .unwrap();
        let working = PathBuf::from(applied.output_path.clone().unwrap());
        let split = apply(
            &working.to_string_lossy(),
            split_transaction(&working),
            DocxSaveMode::WorkingVersion,
        )
        .unwrap();
        let rows = [&applied, &split].map(|response| {
            serde_json::json!({
                "path": response.output_path,
                "transaction": serde_json::to_value(&response.transaction).unwrap(),
                "receipt": serde_json::to_value(&response.receipt).unwrap(),
            })
        });
        let undone = undo(&working).unwrap();
        let undo_row = serde_json::json!({
            "path": undone.output_path,
            "fromRevision": serde_json::to_value(&undone.from_revision).unwrap(),
            "toRevision": serde_json::to_value(&undone.to_revision).unwrap(),
        });
        assert_eq!(
            undo_row["fromRevision"],
            rows[1]["receipt"]["output_revision"]
        );
        assert_eq!(
            undo_row["toRevision"],
            rows[0]["receipt"]["output_revision"]
        );

        // Replay the first row through the core, from the opened document.
        let replay: GlassDocxApplyRequest = serde_json::from_value(serde_json::json!({
            "path": source.to_string_lossy(),
            "transaction": rows[0]["transaction"],
        }))
        .unwrap();
        let (replayed, _) = crate::glass_docx::DocxDocument::open(std::fs::read(&source).unwrap())
            .unwrap()
            .apply(&replay.transaction)
            .unwrap();
        let on_disk = std::fs::read(&working).unwrap();
        assert_eq!(replayed.source_bytes(), on_disk.as_slice());
        assert_eq!(
            serde_json::to_value(crate::glass_docx::DocxRevision::of(&on_disk)).unwrap(),
            undo_row["toRevision"]
        );

        // Past the fork, the row names the first row's base: the opened file.
        let past_fork = undo(&working).unwrap();
        assert_eq!(
            serde_json::to_value(&past_fork.to_revision).unwrap(),
            rows[0]["receipt"]["base_revision"]
        );
        assert_eq!(
            std::fs::read(&working).unwrap(),
            std::fs::read(&source).unwrap()
        );
    }

    /// The ledger keeps one row per save, autosaves included, and never
    /// merges them (only the Version history groups them). This is what
    /// that buys: a typing session's rows — forked, saved in place, undone,
    /// redone, typed over after an undo, split — are, in order, the whole
    /// history of the working version. Replayed through the core from the
    /// opened file, each applied row starts where the row before it left
    /// the file and ends at its receipt's output; each undo or redo row
    /// moves between bytes an earlier row produced; the last state is the
    /// working version on disk, byte for byte.
    #[test]
    fn a_typing_sessions_rows_replay_in_order_to_the_working_version() {
        let dir = tempfile::tempdir().unwrap();
        let source = fixture_copy(dir.path());
        let opened = std::fs::read(&source).unwrap();
        let working = dir.path().join("memo_v02.docx");
        // Each save and its row, exactly as the frontend writes the row.
        let save = |path: &Path, transaction: DocxTransaction| {
            let response = apply(
                &path.to_string_lossy(),
                transaction,
                DocxSaveMode::WorkingVersion,
            )
            .unwrap();
            assert_eq!(
                response.output_path.as_deref(),
                Some(&*working.to_string_lossy())
            );
            (
                "workbench.docx_applied",
                serde_json::json!({
                    "path": response.output_path,
                    "transaction": serde_json::to_value(&response.transaction).unwrap(),
                    "receipt": serde_json::to_value(&response.receipt).unwrap(),
                    "versionId": "memo:export:2",
                }),
            )
        };
        let stepped = |taken: HistoryStep| {
            let event = match taken {
                HistoryStep::Undo { .. } => "workbench.docx_undo",
                HistoryStep::Redo => "workbench.docx_redo",
            };
            let response = step(&working, taken).unwrap();
            (
                event,
                serde_json::json!({
                    "path": response.output_path,
                    "fromRevision": serde_json::to_value(&response.from_revision).unwrap(),
                    "toRevision": serde_json::to_value(&response.to_revision).unwrap(),
                    "versionId": "memo:export:2",
                }),
            )
        };
        let rows = vec![
            save(&source, typing_transaction(&source, " one", false)),
            save(&working, typing_transaction(&working, " two", false)),
            save(&working, typing_transaction(&working, " three", false)),
            stepped(HistoryStep::Undo { before: None }),
            stepped(HistoryStep::Redo),
            stepped(HistoryStep::Undo { before: None }),
            save(&working, typing_transaction(&working, " four", false)),
            save(&working, split_transaction(&working)),
        ];
        assert!(!dir.path().join("memo_v03.docx").exists());

        let revision = |bytes: &[u8]| {
            serde_json::to_value(crate::glass_docx::DocxRevision::of(bytes)).unwrap()
        };
        let mut state = opened.clone();
        let mut produced = vec![opened];
        for (event, row) in &rows {
            if *event == "workbench.docx_applied" {
                let replay: GlassDocxApplyRequest = serde_json::from_value(serde_json::json!({
                    "path": row["path"],
                    "transaction": row["transaction"],
                }))
                .expect("the row is the command's request shape");
                assert_eq!(
                    serde_json::to_value(replay.transaction.base_revision.as_ref().unwrap())
                        .unwrap(),
                    revision(&state),
                    "an applied row starts where the row before it left the file"
                );
                let (replayed, receipt) = crate::glass_docx::DocxDocument::open(state.clone())
                    .unwrap()
                    .apply(&replay.transaction)
                    .unwrap();
                assert!(receipt.verification.passed);
                state = replayed.source_bytes().to_vec();
                assert_eq!(revision(&state), row["receipt"]["output_revision"]);
            } else {
                assert_eq!(revision(&state), row["fromRevision"], "{event}");
                state = produced
                    .iter()
                    .find(|bytes| revision(bytes) == row["toRevision"])
                    .unwrap_or_else(|| panic!("{event} names bytes no earlier row produced"))
                    .clone();
            }
            produced.push(state.clone());
        }
        assert_eq!(state, std::fs::read(&working).unwrap());
        let text = |bytes: &[u8]| {
            crate::glass_docx::DocxDocument::open(bytes.to_vec())
                .unwrap()
                .descriptor()
                .paragraphs
                .iter()
                .map(|paragraph| paragraph.text.clone())
                .collect::<Vec<_>>()
        };
        assert!(text(&state).contains(&" terms paragraph. one two four".to_string()));
    }
}

#[cfg(test)]
#[path = "glass_docx_version_tests.rs"]
mod version_tests;

#[cfg(test)]
#[path = "glass_docx_review_tests.rs"]
mod review_tests;
