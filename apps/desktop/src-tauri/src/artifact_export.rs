use once_cell::sync::Lazy;
use parking_lot::Mutex;
use rust_xlsxwriter::{Color, Format, Workbook};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_shell::ShellExt;

use crate::spreadsheet::a1::column_label_zero_based;
use crate::spreadsheet::export::{
    formula_with_cached_result, safe_filename, value_as_display_string, value_as_number,
    ModelExportError, RebuildConsent,
};
use crate::storage::spreadsheet_model::{SpreadsheetExportCell, SpreadsheetExportRow};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactModeExportRequest {
    pub kind: String,
    pub title: String,
    pub format: String,
    #[serde(default)]
    pub export_id: Option<String>,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub snapshot_id: Option<String>,
    #[serde(default)]
    pub source_path: Option<String>,
    #[serde(default)]
    pub sheet_name: Option<String>,
    #[serde(default)]
    pub body_text: Option<String>,
    #[serde(default)]
    pub columns: Vec<String>,
    #[serde(default)]
    pub rows: Vec<SpreadsheetExportRow>,
    /// The user's "Export anyway" to a `rebuild_consent` answer. Honoured
    /// only for the export id that answer named, and only for the
    /// destination the user picked for it.
    #[serde(default)]
    pub confirm_rebuild: bool,
    /// Save instead of Export: write to `source_path` without asking where,
    /// when that is a workbook file this model came from or wrote. Any other
    /// document (a CSV, one never saved) still gets the save dialog.
    #[serde(default)]
    pub save_in_place: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactModeExportCancelRequest {
    pub export_id: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ArtifactModeExportProgressEvent {
    export_id: String,
    status: String,
    stage: String,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    processed_items: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    total_items: Option<u64>,
    can_cancel: bool,
}

static EXPORT_CANCELLATIONS: Lazy<
    Mutex<HashMap<String, crate::spreadsheet::operation::SpreadsheetCancellationToken>>,
> = Lazy::new(|| Mutex::new(HashMap::new()));

/// Destinations the user picked in the save dialog for exports that then
/// stopped for rebuild consent, by export id. "Export anyway" re-sends the
/// same id with `confirm_rebuild`; the path comes from here, never from the
/// webview, so the consent covers exactly the file the user chose.
static PENDING_REBUILD_CONSENTS: Lazy<Mutex<HashMap<String, PathBuf>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

/// The destination a confirmed rebuild answers. Fails closed: a
/// confirmation that answers no pending refusal writes nothing.
fn take_pending_rebuild_consent(export_id: &str) -> Result<PathBuf, String> {
    PENDING_REBUILD_CONSENTS
        .lock()
        .remove(export_id)
        .ok_or_else(|| {
            "This export confirmation no longer matches a pending export. Export again to \
             choose the file."
                .to_string()
        })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactModeExportResponse {
    pub status: String,
    #[serde(default)]
    pub path: Option<String>,
    pub format: String,
    pub message: String,
    /// Set with status `needs_consent`: the rebuild would lose parts of the
    /// workbook and nothing was written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rebuild_consent: Option<RebuildConsent>,
}

fn export_failure_message(error: &ModelExportError) -> String {
    match error {
        ModelExportError::WhatIfDataTablePreservationBlocked(_) =>
            "Export blocked to protect a what-if data table. Undo the conflicting edit, then export again. To keep that edit, use Excel and import the workbook again. Nothing was written. Reference: GW-EXPORT-WHATIF.".to_string(),
        _ => error.to_string(),
    }
}

pub(crate) async fn export(
    app: AppHandle,
    request: ArtifactModeExportRequest,
) -> Result<ArtifactModeExportResponse, String> {
    if request.format == "google_sheets" {
        return Ok(ArtifactModeExportResponse {
            status: "unavailable".to_string(),
            path: None,
            format: "google_sheets".to_string(),
            message: "Google Sheets export is not available in this build of GlassWork."
                .to_string(),
            rebuild_consent: None,
        });
    }
    let export_id = request
        .export_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("workbench-export-{}", uuid::Uuid::new_v4().simple()));
    let path = if request.confirm_rebuild {
        take_pending_rebuild_consent(&export_id)?
    } else if let Some(path) = save_destination(&request) {
        path
    } else {
        let extension = export_extension(&request);
        let (default_name, preset_dir) =
            export_dialog_defaults(&request, app.path().download_dir().ok());

        let dialog_app = app.clone();
        let filter_extension = extension.clone();
        let chosen = tauri::async_runtime::spawn_blocking(move || {
            let mut builder = dialog_app
                .dialog()
                .file()
                .set_file_name(&default_name)
                .add_filter(filter_extension.to_ascii_uppercase(), &[&filter_extension]);
            if let Some(dir) = preset_dir {
                builder = builder.set_directory(dir);
            }
            builder.blocking_save_file()
        })
        .await
        .map_err(|error| format!("Save dialog failed: {error}"))?;

        let Some(file_path) = chosen else {
            return Ok(ArtifactModeExportResponse {
                status: "cancelled".to_string(),
                path: None,
                format: request.format,
                message: "Export cancelled.".to_string(),
                rebuild_consent: None,
            });
        };
        file_path
            .into_path()
            .map_err(|error| format!("Save location is not a local file path: {error}"))?
    };
    let response_path = path.clone();
    let response_format = request.format.clone();
    let can_cancel = export_supports_cancellation(&request);
    let cancellation = crate::spreadsheet::operation::SpreadsheetCancellationToken::default();
    if can_cancel {
        EXPORT_CANCELLATIONS
            .lock()
            .insert(export_id.clone(), cancellation.clone());
    }
    let progress_app = app.clone();
    let progress_export_id = export_id.clone();
    let operation = crate::spreadsheet::operation::SpreadsheetOperationContext::new(
        cancellation,
        crate::spreadsheet::operation::SpreadsheetOperationLimits::default(),
    )
    .with_progress(move |progress| {
        emit_export_progress(
            &progress_app,
            &progress_export_id,
            "running",
            progress.phase.as_str(),
            progress.message,
            progress.completed,
            progress.total,
            can_cancel,
        );
    });
    emit_export_progress(
        &app,
        &export_id,
        "running",
        "opening",
        "Preparing export",
        None,
        None,
        can_cancel,
    );

    let worker_path = path.clone();
    let worker_result = tauri::async_runtime::spawn_blocking(move || {
        export_artifact_mode_to_path_with_context(&worker_path, request, &operation)
    })
    .await;
    EXPORT_CANCELLATIONS.lock().remove(&export_id);
    let result = worker_result.map_err(|error| {
        emit_export_progress(
            &app,
            &export_id,
            "failed",
            "failed",
            format!("Document export worker failed: {error}"),
            None,
            None,
            false,
        );
        format!("Document export worker failed: {error}")
    })?;
    let (exported_format, export_message) = match result {
        Ok(result) => {
            emit_export_progress(
                &app,
                &export_id,
                "completed",
                "completed",
                "Export complete",
                None,
                None,
                false,
            );
            result
        }
        Err(ModelExportError::NeedsRebuildConsent(consent)) => {
            emit_export_progress(
                &app,
                &export_id,
                "cancelled",
                "cancelled",
                "Waiting for your confirmation",
                None,
                None,
                false,
            );
            PENDING_REBUILD_CONSENTS.lock().insert(export_id, path);
            return Ok(ArtifactModeExportResponse {
                status: "needs_consent".to_string(),
                path: Some(response_path.to_string_lossy().into_owned()),
                format: response_format,
                message: consent.to_string(),
                rebuild_consent: Some(consent),
            });
        }
        Err(error) => {
            let error = export_failure_message(&error);
            let cancelled = error.contains("spreadsheet_operation_cancelled");
            emit_export_progress(
                &app,
                &export_id,
                if cancelled { "cancelled" } else { "failed" },
                if cancelled { "cancelled" } else { "failed" },
                if cancelled {
                    "Export cancelled".to_string()
                } else {
                    error.clone()
                },
                None,
                None,
                false,
            );
            return Err(error);
        }
    };

    Ok(ArtifactModeExportResponse {
        status: "exported".to_string(),
        path: Some(response_path.to_string_lossy().into_owned()),
        format: exported_format,
        message: export_message,
        rebuild_consent: None,
    })
}

pub(crate) fn cancel(request: ArtifactModeExportCancelRequest) -> Result<(), String> {
    let export_id = request.export_id.trim();
    if export_id.is_empty() {
        return Err("exportId is required.".to_string());
    }
    if let Some(cancellation) = EXPORT_CANCELLATIONS.lock().get(export_id) {
        cancellation.cancel();
    }
    Ok(())
}

/// Cancellation is a capability of the selected exporter, not of the
/// export dialog. The bounded live-model spreadsheet writers checkpoint;
/// the legacy in-memory spreadsheet writer and current Word/PDF
/// writers do not yet have a safe pre-commit checkpoint.
fn export_supports_cancellation(request: &ArtifactModeExportRequest) -> bool {
    request.kind == "spreadsheet"
        && request
            .model_id
            .as_deref()
            .is_some_and(|id| !id.trim().is_empty())
        && matches!(request.format.as_str(), "xlsx" | "csv")
}

#[allow(clippy::too_many_arguments)]
fn emit_export_progress(
    app: &AppHandle,
    export_id: &str,
    status: &str,
    stage: &str,
    message: impl Into<String>,
    processed_items: Option<u64>,
    total_items: Option<u64>,
    can_cancel: bool,
) {
    if let Err(error) = app.emit(
        "workbench:export_progress",
        ArtifactModeExportProgressEvent {
            export_id: export_id.to_string(),
            status: status.to_string(),
            stage: stage.to_string(),
            message: message.into(),
            processed_items,
            total_items,
            can_cancel,
        },
    ) {
        tracing::warn!(target: "workbench", "could not emit export progress: {error}");
    }
}

pub(crate) fn ensure_export_path_exists(raw: &str) -> Result<(), String> {
    let path = Path::new(raw);
    if !path.exists() {
        return Err(format!(
            "Exported file no longer exists: {}",
            path.display()
        ));
    }
    Ok(())
}

const OPENABLE_EXPORT_EXTENSIONS: [&str; 9] = [
    "xlsx", "xlsm", "xls", "csv", "docx", "pptx", "pptm", "potx", "pdf",
];

pub(crate) fn ensure_openable_export_path(raw: &str) -> Result<PathBuf, String> {
    let path = Path::new(raw)
        .canonicalize()
        .map_err(|_| format!("Exported file no longer exists: {raw}"))?;
    if !path.is_file() {
        return Err(format!("Export path is not a file: {}", path.display()));
    }
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if !OPENABLE_EXPORT_EXTENSIONS.contains(&extension.as_str())
        && !crate::image_preview::is_image_extension(&extension)
    {
        return Err(format!(
            "Refusing to open '{}': only exported documents and images ({}) can be opened.",
            path.display(),
            [
                OPENABLE_EXPORT_EXTENSIONS.as_slice(),
                crate::image_preview::IMAGE_EXTENSIONS
            ]
            .concat()
            .join(", ")
        ));
    }
    Ok(path)
}

pub(crate) fn reveal(app: AppHandle, path: String) -> Result<(), String> {
    ensure_export_path_exists(&path)?;
    let export_path = Path::new(&path);
    if export_path.is_dir() {
        #[allow(deprecated)]
        app.shell()
            .open(path, None)
            .map_err(|error| format!("Could not open folder in the file manager: {error}"))?;
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        app.shell()
            .command("open")
            .args(["-R", &path])
            .spawn()
            .map_err(|error| format!("Could not reveal file in Finder: {error}"))?;
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        let _ = app;
        reveal_file_in_explorer(Path::new(&path))
    }
    #[cfg(target_os = "linux")]
    {
        let parent = Path::new(&path)
            .parent()
            .map(|dir| dir.to_string_lossy().into_owned())
            .ok_or_else(|| "Exported file has no containing folder.".to_string())?;
        #[allow(deprecated)]
        app.shell()
            .open(parent, None)
            .map_err(|error| format!("Could not open containing folder: {error}"))?;
        Ok(())
    }
}

pub(crate) fn open(app: AppHandle, path: String) -> Result<(), String> {
    let path = ensure_openable_export_path(&path)?;
    #[allow(deprecated)]
    app.shell()
        .open(path.to_string_lossy().into_owned(), None)
        .map_err(|error| format!("Could not open file: {error}"))
}

#[cfg(target_os = "windows")]
fn reveal_file_in_explorer(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::{
        ILClone, ILCreateFromPathW, ILFindLastID, ILFree, ILRemoveLastID,
        SHOpenFolderAndSelectItems,
    };

    // Canonicalizing on Windows commonly produces a verbatim `\\?\` path.
    // Filesystem APIs accept it, but Explorer's shell item APIs do not.
    let explorer_path = explorer_compatible_path(path);
    let wide: Vec<u16> = explorer_path
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    unsafe {
        let item = ILCreateFromPathW(wide.as_ptr());
        if item.is_null() {
            return Err(format!(
                "Could not create an Explorer item for '{}'.",
                path.display()
            ));
        }

        let folder = ILClone(item);
        if folder.is_null() {
            ILFree(item);
            return Err(format!(
                "Could not create an Explorer folder item for '{}'.",
                path.display()
            ));
        }
        if ILRemoveLastID(folder) == 0 {
            ILFree(folder);
            ILFree(item);
            return Err(format!(
                "Could not resolve the containing folder for '{}'.",
                path.display()
            ));
        }

        let child = ILFindLastID(item) as *const _;
        let children = [child];
        let result = SHOpenFolderAndSelectItems(folder, 1, children.as_ptr(), 0);
        ILFree(folder);
        ILFree(item);

        if result < 0 {
            return Err(format!(
                "Could not reveal '{}' in File Explorer (HRESULT 0x{:08X}).",
                path.display(),
                result as u32
            ));
        }
    }
    Ok(())
}

/// Convert a Windows verbatim path to the ordinary drive/UNC spelling that
/// Explorer's shell APIs accept. Other paths pass through unchanged.
#[cfg(any(target_os = "windows", test))]
fn explorer_compatible_path(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    path.to_path_buf()
}

/// The file a Save writes without asking, or `None` when the user has to pick
/// one. The path comes from the webview, so the model itself must know it:
/// it was opened from this file, or wrote it before.
fn save_destination(request: &ArtifactModeExportRequest) -> Option<PathBuf> {
    if !request.save_in_place || request.kind != "spreadsheet" || request.format != "xlsx" {
        return None;
    }
    let model_id = request.model_id.as_deref()?.trim();
    let path = PathBuf::from(request.source_path.as_deref()?.trim());
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    if extension != export_extension(request) || !path.parent()?.is_dir() {
        return None;
    }
    let record = crate::storage::spreadsheet_model::get_model_record(model_id).ok()?;
    // A model cut short at import must not replace the complete file.
    if record.truncated {
        return None;
    }
    crate::storage::spreadsheet_model::model_has_artifact_path(model_id, path.to_str()?)
        .unwrap_or(false)
        .then_some(path)
}

/// A CSV's first Save suggests the CSV's own name as a workbook: there is no
/// earlier workbook version for a `_v02` to follow.
fn first_save_name(request: &ArtifactModeExportRequest) -> Option<PathBuf> {
    if !request.save_in_place {
        return None;
    }
    let source = Path::new(request.source_path.as_deref()?.trim());
    let extension = source.extension()?.to_str()?.to_ascii_lowercase();
    if !matches!(extension.as_str(), "csv" | "tsv") {
        return None;
    }
    let suggested = source.with_extension(export_extension(request));
    (!suggested.exists()).then_some(suggested)
}

fn export_extension(request: &ArtifactModeExportRequest) -> String {
    crate::spreadsheet::model_export_extension(request.model_id.as_deref(), &request.format)
}

/// A tab the user renamed in Workbench must name the save dialog: keep the
/// source's folder but swap in the visible title when it no longer matches
/// the source file (ignoring its extension and any `_vNN` version suffix).
fn renamed_export_path(suggested: PathBuf, title: &str, extension: &str) -> PathBuf {
    let title = title.trim();
    let title_stem = Path::new(title)
        .extension()
        .and_then(|ext| ext.to_str())
        .filter(|ext| {
            [extension, "xlsx", "csv", "tsv"]
                .iter()
                .any(|known| ext.eq_ignore_ascii_case(known))
        })
        .map_or(title, |ext| &title[..title.len() - ext.len() - 1])
        .replace(['/', '\\', ':'], "-");
    let title_stem = title_stem.trim();
    let Some(source_stem) = suggested.file_stem().and_then(|stem| stem.to_str()) else {
        return suggested;
    };
    if title_stem.is_empty()
        || unversioned_stem(source_stem).eq_ignore_ascii_case(unversioned_stem(title_stem))
    {
        return suggested;
    }
    let renamed = suggested.with_file_name(format!("{title_stem}.{extension}"));
    if renamed.exists() {
        crate::storage::artifact_versions::next_available_versioned_path(&renamed)
    } else {
        renamed
    }
}

fn unversioned_stem(stem: &str) -> &str {
    match stem.rsplit_once("_v") {
        Some((base, digits))
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) =>
        {
            base
        }
        _ => stem,
    }
}

pub(crate) fn export_dialog_defaults(
    request: &ArtifactModeExportRequest,
    downloads_dir: Option<PathBuf>,
) -> (String, Option<PathBuf>) {
    let extension = export_extension(request);
    if let Some(suggested) = first_save_name(request) {
        let suggested = renamed_export_path(suggested, &request.title, &extension);
        if let Some(name) = suggested.file_name().and_then(|name| name.to_str()) {
            let directory = suggested
                .parent()
                .filter(|parent| parent.is_dir())
                .map(Path::to_path_buf)
                .or(downloads_dir);
            return (name.to_string(), directory);
        }
    }
    let record = request
        .model_id
        .as_deref()
        .and_then(|model_id| crate::storage::spreadsheet_model::get_model_record(model_id).ok());
    let model_source_path = record
        .as_ref()
        .and_then(|model| model.source_path.as_deref());
    if let Some(session_source_path) = request
        .source_path
        .as_deref()
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .filter(|path| model_source_path != Some(*path))
    {
        let source = PathBuf::from(session_source_path);
        let suggested = if source.exists() {
            crate::spreadsheet::export::versioned_default_export_path(
                session_source_path,
                &extension,
            )
        } else {
            source
        };
        let suggested = renamed_export_path(suggested, &request.title, &extension);
        if let Some(name) = suggested.file_name().and_then(|name| name.to_str()) {
            let directory = suggested
                .parent()
                .filter(|parent| parent.is_dir())
                .map(Path::to_path_buf)
                .or(downloads_dir.clone());
            return (name.to_string(), directory);
        }
    }
    if let Some(record) = record {
        let imported = record.source_hash.is_some();
        if let Some(source_path) = record.source_path {
            let suggested = if imported {
                crate::spreadsheet::export::versioned_default_export_path(&source_path, &extension)
            } else {
                PathBuf::from(source_path)
            };
            let suggested = renamed_export_path(suggested, &request.title, &extension);
            if let Some(name) = suggested.file_name().and_then(|name| name.to_str()) {
                let directory = suggested
                    .parent()
                    .filter(|parent| parent.is_dir())
                    .map(Path::to_path_buf)
                    .or(downloads_dir);
                return (name.to_string(), directory);
            }
        }
    }
    (
        format!(
            "{}.{extension}",
            safe_filename(&request.title, "document-export"),
        ),
        downloads_dir,
    )
}

/// Write an artifact export to `path`. This is the one format-dispatch
/// boundary shared by the UI command and round-trip integration tests.
pub fn export_artifact_mode_to_path(
    path: &Path,
    request: ArtifactModeExportRequest,
) -> Result<(String, String), String> {
    export_artifact_mode_to_path_with_context(
        path,
        request,
        &crate::spreadsheet::operation::SpreadsheetOperationContext::default(),
    )
    .map_err(|error| error.to_string())
}

/// Errors stay typed so a spreadsheet rebuild's consent refusal reaches the
/// UI as data; preservation refusals also retain their typed reason until
/// the UI message boundary. Other failures use `ModelExportError::Failed`.
pub fn export_artifact_mode_to_path_with_context(
    path: &Path,
    request: ArtifactModeExportRequest,
    context: &crate::spreadsheet::operation::SpreadsheetOperationContext,
) -> Result<(String, String), ModelExportError> {
    match (request.kind.as_str(), request.format.as_str()) {
        ("spreadsheet", "xlsx") => {
            if let Some(model_id) = request.model_id.as_deref() {
                let receipt = crate::spreadsheet::export::export_model_artifact(
                    path,
                    crate::spreadsheet::export::ModelExportRequest {
                        model_id,
                        snapshot_id: request.snapshot_id.as_deref(),
                        sheet_name: None,
                        format: "xlsx",
                        confirm_rebuild: request.confirm_rebuild,
                    },
                    crate::storage::artifact_versions::ArtifactPublication::Replace,
                    context,
                    // The user picked this destination in the save dialog.
                    |_| Ok(()),
                )?;
                return Ok(("xlsx".to_string(), receipt.message));
            }
            write_spreadsheet_xlsx(path, &request)?;
            Ok((
                "xlsx".to_string(),
                "Spreadsheet exported with formulas, formatting, comments, and provenance metadata."
                    .to_string(),
            ))
        }
        ("spreadsheet", "csv") => {
            let model_id = request
                .model_id
                .as_deref()
                .ok_or_else(|| "CSV export requires a live spreadsheet model.".to_string())?;
            let message = crate::spreadsheet::export_model_sheet_csv_with_context(
                model_id,
                request.sheet_name.as_deref(),
                path,
                context,
            )?;
            Ok(("csv".to_string(), message))
        }
        ("word", "md" | "txt") => {
            let body = request.body_text.as_deref().unwrap_or("");
            publish_document_bytes(path, body.as_bytes())?;
            Ok((
                request.format.clone(),
                "Document text exported.".to_string(),
            ))
        }
        ("word", "docx") => {
            write_word_docx(path, &request)?;
            Ok((
                "docx".to_string(),
                "Word document exported as DOCX with review-mode markup and comments metadata."
                    .to_string(),
            ))
        }
        ("word", "pdf") => {
            let body = request
                .body_text
                .as_deref()
                .unwrap_or("GlassWork Word document export.");
            crate::document_extract::create_text_pdf(path, &request.title, body)?;
            Ok((
                "pdf".to_string(),
                "Word document exported as a plain-text PDF: one Helvetica face, no styles, tables, or images."
                    .to_string(),
            ))
        }
        (kind, format) => Err(format!("{kind} export to {format} is not available yet.").into()),
    }
}

fn write_spreadsheet_xlsx(path: &Path, request: &ArtifactModeExportRequest) -> Result<(), String> {
    let mut workbook = Workbook::new();
    let header_format = Format::new()
        .set_bold()
        .set_font_color(Color::RGB(0xD9E3F7))
        .set_background_color(Color::RGB(0x1D2A44));
    let label_format = Format::new().set_bold();
    let number_format = Format::new().set_num_format("#,##0.0");
    let percent_format = Format::new().set_num_format("0.0%");
    let formats = SpreadsheetExportFormats {
        number: &number_format,
        percent: &percent_format,
    };

    {
        let sheet = workbook.add_worksheet();
        sheet
            .set_name("Spreadsheet")
            .map_err(|error| format!("Failed to name export sheet: {error}"))?;
        sheet
            .set_column_width(0, 28)
            .map_err(|error| format!("Failed to size metric column: {error}"))?;
        for column in 1..request.columns.len() {
            sheet
                .set_column_width(column as u16, 14)
                .map_err(|error| format!("Failed to size value column: {error}"))?;
        }
        for (column, title) in request.columns.iter().enumerate() {
            sheet
                .write_string_with_format(0, column as u16, title, &header_format)
                .map_err(|error| format!("Failed to write spreadsheet header: {error}"))?;
        }
        for (row_index, row) in request.rows.iter().enumerate() {
            let excel_row = (row_index + 1) as u32;
            sheet
                .write_string_with_format(excel_row, 0, &row.label, &label_format)
                .map_err(|error| format!("Failed to write spreadsheet row label: {error}"))?;
            for (cell_index, cell) in row.cells.iter().enumerate() {
                write_export_cell(sheet, excel_row, (cell_index + 1) as u16, cell, &formats)?;
            }
        }
    }

    write_metadata_sheet(&mut workbook, request)?;
    crate::storage::artifact_versions::publish_artifact_with(
        path,
        crate::storage::artifact_versions::ArtifactPublication::Replace,
        |staged| save_spreadsheet_workbook(&mut workbook, staged, path),
    )
    .map(|_| ())
}

fn save_spreadsheet_workbook(
    workbook: &mut Workbook,
    path: &Path,
    destination: &Path,
) -> Result<(), String> {
    let file = std::fs::File::create(path)
        .map_err(|error| format!("Failed to save {}: {error}", destination.display()))?;
    #[cfg(feature = "eval-runner")]
    let file = crate::desktop_eval::SerializationCheckpointWriter::new(file, destination, path);
    workbook
        .save_to_writer(file)
        .map_err(|error| format!("Failed to save {}: {error}", destination.display()))
}

struct SpreadsheetExportFormats<'a> {
    number: &'a Format,
    percent: &'a Format,
}

fn write_export_cell(
    sheet: &mut rust_xlsxwriter::Worksheet,
    row: u32,
    column: u16,
    cell: &SpreadsheetExportCell,
    formats: &SpreadsheetExportFormats<'_>,
) -> Result<(), String> {
    let explicit_format;
    let format = match cell.number_format.as_deref() {
        Some("percent") => formats.percent,
        None | Some("") | Some("number") => formats.number,
        Some("text" | "@") => {
            explicit_format = Format::new().set_num_format("@");
            &explicit_format
        }
        Some(code) => {
            explicit_format = Format::new().set_num_format(code);
            &explicit_format
        }
    };
    if let Some(formula) = cell
        .formula
        .as_deref()
        .filter(|formula| !formula.trim().is_empty())
    {
        let excel_formula = if formula.trim_start().starts_with('=') {
            formula.trim().to_string()
        } else {
            format!("={}", formula.trim())
        };
        let display = cell
            .value
            .as_ref()
            .map(value_as_display_string)
            .unwrap_or_default();
        if display.trim() == "#ERROR!" {
            sheet
                .write_string(row, column, excel_formula)
                .map_err(|error| format!("Failed to write unparsable formula cell: {error}"))?;
            return Ok(());
        }
        sheet
            .write_formula_with_format(
                row,
                column,
                formula_with_cached_result(&excel_formula, &display),
                format,
            )
            .map_err(|error| format!("Failed to write formula cell: {error}"))?;
        return Ok(());
    }

    if let Some(value) = cell.value.as_ref() {
        if matches!(cell.number_format.as_deref(), Some("text" | "@")) {
            sheet
                .write_string_with_format(row, column, value_as_display_string(value), format)
                .map_err(|error| format!("Failed to write text cell: {error}"))?;
        } else if let Some(number) = value_as_number(value) {
            sheet
                .write_number_with_format(row, column, number, format)
                .map_err(|error| format!("Failed to write numeric cell: {error}"))?;
        } else {
            sheet
                .write_string(row, column, value_as_display_string(value))
                .map_err(|error| format!("Failed to write text cell: {error}"))?;
        }
        return Ok(());
    }

    sheet
        .write_string(row, column, "")
        .map(|_| ())
        .map_err(|error| format!("Failed to write blank cell: {error}"))
}

fn write_metadata_sheet(
    workbook: &mut Workbook,
    request: &ArtifactModeExportRequest,
) -> Result<(), String> {
    let header_format = Format::new()
        .set_bold()
        .set_font_color(Color::RGB(0xD9E3F7))
        .set_background_color(Color::RGB(0x243B62));
    let sheet = workbook.add_worksheet();
    sheet
        .set_name("GlassWork Metadata")
        .map_err(|error| format!("Failed to name metadata sheet: {error}"))?;
    for (column, title) in ["Cell", "Comment", "Provenance"].iter().enumerate() {
        sheet
            .write_string_with_format(0, column as u16, *title, &header_format)
            .map_err(|error| format!("Failed to write metadata header: {error}"))?;
    }
    sheet
        .set_column_width(0, 12)
        .map_err(|error| format!("Failed to size metadata cell column: {error}"))?;
    sheet
        .set_column_width(1, 48)
        .map_err(|error| format!("Failed to size metadata comment column: {error}"))?;
    sheet
        .set_column_width(2, 48)
        .map_err(|error| format!("Failed to size metadata provenance column: {error}"))?;

    let mut metadata_row = 1;
    if let (Some(source_path), Some(snapshot_id)) = (
        request
            .source_path
            .as_deref()
            .filter(|path| !path.trim().is_empty()),
        request
            .snapshot_id
            .as_deref()
            .filter(|snapshot| !snapshot.trim().is_empty()),
    ) {
        sheet
            .write_string(metadata_row, 0, "Source revision")
            .map_err(|error| format!("Failed to write source revision label: {error}"))?;
        sheet
            .write_string(
                metadata_row,
                2,
                format!("{source_path} sha256:{snapshot_id}"),
            )
            .map_err(|error| format!("Failed to write source revision: {error}"))?;
        metadata_row += 1;
    }
    for (row_index, row) in request.rows.iter().enumerate() {
        for (cell_index, cell) in row.cells.iter().enumerate() {
            if cell.comment.is_none() && cell.provenance_label.is_none() {
                continue;
            }
            let cell_label = format!(
                "{}{}",
                column_label_zero_based(cell_index + 1),
                row_index + 2
            );
            sheet
                .write_string(metadata_row, 0, cell_label)
                .map_err(|error| format!("Failed to write metadata cell label: {error}"))?;
            sheet
                .write_string(metadata_row, 1, cell.comment.as_deref().unwrap_or(""))
                .map_err(|error| format!("Failed to write metadata comment: {error}"))?;
            sheet
                .write_string(
                    metadata_row,
                    2,
                    cell.provenance_label.as_deref().unwrap_or(""),
                )
                .map_err(|error| format!("Failed to write metadata provenance: {error}"))?;
            metadata_row += 1;
        }
    }
    Ok(())
}

fn write_word_docx(path: &Path, request: &ArtifactModeExportRequest) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("Could not create DOCX output dir: {error}"))?;
    }
    let body = request
        .body_text
        .as_deref()
        .unwrap_or("GlassWork Word document export.");
    let document = crate::glass_docx::DocxDocument::create(&crate::glass_docx::DocxCreateSpec {
        title: Some(request.title.clone()),
        creator: Some("GlassWork".to_string()),
        created: Some(crate::utils::now_iso()),
        paragraphs: body
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(|line| crate::glass_docx::DocxNewParagraph {
                text: line.to_string(),
                style: None,
            })
            .collect(),
        ..Default::default()
    })?;
    publish_document_bytes(path, document.source_bytes())
}

fn publish_document_bytes(path: &Path, bytes: &[u8]) -> Result<(), String> {
    crate::storage::artifact_versions::publish_artifact_with(
        path,
        crate::storage::artifact_versions::ArtifactPublication::Replace,
        |staged| {
            fs::write(staged, bytes).map_err(|error| format!("Could not write document: {error}"))
        },
    )
    .map(|_| ())
}

#[cfg(test)]
mod cancellation_tests {
    use super::*;

    #[test]
    fn xirr_real_retained_export_saves_valid_formula_caches() {
        xirr_export_case(
            include_bytes!("../tests/fixtures/xirr-two-year-saved-cache-styled.xlsx"),
            "Lossless in-place export:",
            "retained",
        );
    }

    #[test]
    fn xirr_rebuilt_export_saves_valid_formula_caches() {
        xirr_export_case(
            include_bytes!("../tests/fixtures/xirr-two-year-saved-cache.xlsx"),
            "Rebuilt workbook:",
            "rebuilt",
        );
    }

    fn xirr_export_case(fixture: &[u8], expected_prefix: &str, label: &str) {
        use crate::spreadsheet::{
            operation::SpreadsheetOperationContext, ops::SpreadsheetModelOperation,
        };
        use crate::storage::spreadsheet_model;
        use calamine::{Data, Reader};
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("input.xlsx");
        fs::write(&source, fixture).unwrap();
        let original = fs::read(&source).unwrap();
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let imported = crate::spreadsheet::import_spreadsheet_file_streaming(
            crate::spreadsheet::SpreadsheetFileImportRequest {
                model_root: &temp.path().join("models"),
                path: &source,
                project_id: None,
                session_id: None,
                title: "XIRR saved-cache regression".into(),
            },
            &SpreadsheetOperationContext::default(),
        )
        .unwrap()
        .unwrap();
        let cases = [
            ("Downside30", 30.0_f64),
            ("Downside40", 40.0),
            ("Positive144", 144.0),
        ];
        let refs: Vec<_> = cases
            .iter()
            .flat_map(|(sheet, _)| {
                ["C1", "C2"].map(|cell| (Some(sheet.to_string()), cell.to_string()))
            })
            .collect();
        crate::spreadsheet::apply_operations(
            &imported.model_id,
            "user",
            cases
                .iter()
                .map(|(sheet, ending)| SpreadsheetModelOperation::SetCell {
                    sheet: sheet.to_string(),
                    cell: "A2".into(),
                    value: Some(serde_json::json!(ending)),
                    formula: None,
                })
                .collect(),
        )
        .unwrap();
        let before = spreadsheet_model::read_live_cells(&imported.model_id, &refs).unwrap();
        let output = temp.path().join("xirr-export.xlsx");
        let (format, message) = export_artifact_mode_to_path(
            &output,
            request("spreadsheet", "xlsx", Some(&imported.model_id)),
        )
        .unwrap();
        let saved = fs::read(&output).unwrap();
        if let Some(root) = std::env::var_os("GLASSWORK_TEST_XIRR_OUTPUT") {
            let root = PathBuf::from(root).join(label);
            fs::create_dir_all(&root).unwrap();
            fs::write(root.join("input.xlsx"), &original).unwrap();
            fs::write(root.join("saved.xlsx"), &saved).unwrap();
            fs::write(root.join("export-receipt.json"), serde_json::to_vec_pretty(&serde_json::json!({"format": format, "message": message, "beforeExport": before})).unwrap()).unwrap();
        }
        assert_eq!(format, "xlsx");
        assert!(message.starts_with(expected_prefix), "{message}");
        let mut workbook = crate::spreadsheet::open_calamine_workbook(&output).unwrap();
        for (sheet, ending) in cases {
            let expected = (ending / 100.0).sqrt() - 1.0;
            let cells = workbook.worksheet_range(sheet).unwrap();
            let formulas = workbook.worksheet_formula(sheet).unwrap();
            assert_eq!(cells.get_value((1, 0)), Some(&Data::Float(ending)));
            for (row, formula) in [(0, "XIRR(A1:A2,B1:B2)"), (1, "XIRR(A1:A2,B1:B2,-0.5)")] {
                assert_eq!(
                    formulas.get_value((row, 2)).map(String::as_str),
                    Some(formula)
                );
                let Some(Data::Float(value)) = cells.get_value((row, 2)) else {
                    panic!("missing saved XIRR cache")
                };
                println!(
                    "saved {sheet}!C{}={value:.15}, expected={expected:.15}",
                    row + 1
                );
                assert!(value.is_finite() && *value > -1.0 && (*value - expected).abs() < 1e-7);
            }
        }
        crate::spreadsheet::evict_session(&imported.model_id);
        let reopened = crate::spreadsheet::import_spreadsheet_file_streaming(
            crate::spreadsheet::SpreadsheetFileImportRequest {
                model_root: &temp.path().join("reopened-models"),
                path: &output,
                project_id: None,
                session_id: None,
                title: "Reopened XIRR export".into(),
            },
            &SpreadsheetOperationContext::default(),
        )
        .unwrap()
        .unwrap();
        assert_ne!(imported.model_id, reopened.model_id);
        let after = spreadsheet_model::read_live_cells(&reopened.model_id, &refs).unwrap();
        assert_eq!(after.len(), 6);
        if let Some(root) = std::env::var_os("GLASSWORK_TEST_XIRR_OUTPUT") {
            fs::write(
                PathBuf::from(root).join(label).join("reopened-cells.json"),
                serde_json::to_vec_pretty(&after).unwrap(),
            )
            .unwrap();
        }
        for cell in after {
            let ending = cases
                .iter()
                .find(|(name, _)| *name == cell.sheet_name)
                .unwrap()
                .1;
            // A fresh import exposes the on-disk numeric cache as display_value;
            // calculated_value_json is populated only by later engine evaluation.
            assert_eq!(cell.value_type.as_deref(), Some("n"));
            let value = cell
                .display_value
                .as_deref()
                .unwrap()
                .parse::<f64>()
                .unwrap();
            assert!(
                value > -1.0 && (value - ((ending / 100.0).sqrt() - 1.0)).abs() < 1e-7,
                "{cell:?}"
            );
            assert!(cell.formula.as_ref().unwrap().contains("XIRR"));
        }
        assert_eq!(fs::read(&output).unwrap(), saved);
        assert_eq!(fs::read(&source).unwrap(), original);
    }

    #[test]
    fn successful_whatif_input_edit_export_receipt_retains_calculation_warning() {
        use crate::spreadsheet::operation::SpreadsheetOperationContext;
        use crate::spreadsheet::ops::SpreadsheetModelOperation;
        use calamine::{Data, Reader};
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("input.xlsx");
        fs::write(
            &source,
            include_bytes!("../tests/fixtures/whatif-native-label-control.xlsx"),
        )
        .unwrap();
        let original = fs::read(&source).unwrap();
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let imported = crate::spreadsheet::import_spreadsheet_file_streaming(
            crate::spreadsheet::SpreadsheetFileImportRequest {
                model_root: &dir.path().join("models"),
                path: &source,
                project_id: None,
                session_id: None,
                title: "Warning receipt".into(),
            },
            &SpreadsheetOperationContext::default(),
        )
        .unwrap()
        .unwrap();
        crate::spreadsheet::apply_operations(
            &imported.model_id,
            "user",
            vec![SpreadsheetModelOperation::SetCell {
                sheet: "not found".into(),
                cell: "B1".into(),
                value: Some(serde_json::json!(42)),
                formula: None,
            }],
        )
        .unwrap();
        let output = dir.path().join("export.xlsx");
        let (format, message) = export_artifact_mode_to_path(
            &output,
            request("spreadsheet", "xlsx", Some(&imported.model_id)),
        )
        .unwrap();
        assert_eq!(format, "xlsx");
        assert!(
            message.starts_with("Lossless in-place export:"),
            "{message}"
        );
        assert!(message.contains("Calculation limitation:"), "{message}");
        assert!(
            message.contains("may be stale after input edits"),
            "{message}"
        );
        let mut workbook = crate::spreadsheet::open_calamine_workbook(&output).unwrap();
        let cells = workbook.worksheet_range("not found").unwrap();
        assert_eq!(cells.get_value((0, 1)), Some(&Data::Float(42.0)));
        assert_eq!(cells.get_value((4, 2)), Some(&Data::Float(12.0)));
        assert_eq!(fs::read(&source).unwrap(), original);
        // The exact successful worker result is carried by the command's DTO.
        // Save-dialog/Tauri IPC execution is deliberately not claimed here.
        let receipt = ArtifactModeExportResponse {
            status: "exported".into(),
            path: Some(output.to_string_lossy().into_owned()),
            format,
            message,
            rebuild_consent: None,
        };
        if let Some(path) = std::env::var_os("GLASSWORK_TEST_EXPORT_RECEIPT") {
            let path = PathBuf::from(path);
            fs::copy(&output, path.with_file_name("actual-export.xlsx")).unwrap();
            fs::write(path, serde_json::to_vec_pretty(&receipt).unwrap()).unwrap();
        }
    }

    #[test]
    fn preservation_guidance_uses_the_typed_reason_not_label_keywords() {
        let expected="Export blocked to protect a what-if data table. Undo the conflicting edit, then export again. To keep that edit, use Excel and import the workbook again. Nothing was written. Reference: GW-EXPORT-WHATIF.";
        for label in [
            "Model",
            "not found",
            "permission denied",
            "/Users/Synthetic/private?token=secret",
        ] {
            let detail = format!("Export blocked at {label}!C4");
            let error = ModelExportError::WhatIfDataTablePreservationBlocked(detail.clone());
            assert_eq!(
                error.to_string(),
                detail,
                "legacy domain detail remains compatible"
            );
            assert_eq!(export_failure_message(&error), expected);
        }
        for raw in [
            "File not found: /Synthetic/missing.xlsx",
            "permission denied",
            "Export blocked to preserve what-if prose without a typed reason",
        ] {
            assert_eq!(
                export_failure_message(&ModelExportError::Failed(raw.into())),
                raw
            );
        }
    }

    fn request(kind: &str, format: &str, model_id: Option<&str>) -> ArtifactModeExportRequest {
        ArtifactModeExportRequest {
            kind: kind.to_string(),
            title: "Test".to_string(),
            format: format.to_string(),
            export_id: None,
            model_id: model_id.map(ToOwned::to_owned),
            snapshot_id: None,
            source_path: None,
            sheet_name: None,
            body_text: None,
            columns: Vec::new(),
            rows: Vec::new(),
            confirm_rebuild: false,
            save_in_place: false,
        }
    }

    #[test]
    fn document_text_exports_preserve_exact_unicode_and_original_on_failure() {
        let dir = tempfile::tempdir().unwrap();
        let body = "# Quarterly review\n\nMargin: 26.67% — approved\n  preserved indent\n";
        for format in ["md", "txt"] {
            let path = dir.path().join(format!("review.{format}"));
            let mut export = request("word", format, None);
            export.body_text = Some(body.to_string());
            let receipt = export_artifact_mode_to_path(&path, export.clone()).unwrap();
            assert_eq!(receipt.0, format);
            assert_eq!(fs::read(&path).unwrap(), body.as_bytes());
            let blocked = dir.path().join(format!("blocked.{format}"));
            fs::create_dir(&blocked).unwrap();
            fs::write(blocked.join("preserved"), b"original").unwrap();
            assert!(export_artifact_mode_to_path(&blocked, export).is_err());
            assert_eq!(fs::read(blocked.join("preserved")).unwrap(), b"original");
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 4);
    }

    #[test]
    fn xlsx_failed_placement_preserves_destination_and_cleans_staging() {
        let dir = tempfile::tempdir().unwrap();
        let destination = dir.path().join("existing.xlsx");
        std::fs::create_dir(&destination).unwrap();
        let sentinel = destination.join("preserved");
        std::fs::write(&sentinel, b"unrelated content").unwrap();
        let result = write_spreadsheet_xlsx(&destination, &request("spreadsheet", "xlsx", None));
        assert!(result.is_err());
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"unrelated content");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn xlsx_preserves_explicit_formats_and_text_identifiers() {
        use calamine::Reader;
        use std::io::Read;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("formats.xlsx");
        let mut export = request("spreadsheet", "xlsx", None);
        export.columns = vec![
            "Row".into(),
            "Positive".into(),
            "Negative".into(),
            "Identifier".into(),
        ];
        export.rows = vec![SpreadsheetExportRow {
            label: "Values".into(),
            cells: [
                (serde_json::json!(0.375), "0.0%"),
                (serde_json::json!(-0.001), "0.000%"),
                (serde_json::json!("00123"), "text"),
            ]
            .into_iter()
            .map(|(value, format)| SpreadsheetExportCell {
                value: Some(value),
                formula: None,
                number_format: Some(format.into()),
                comment: None,
                provenance_label: None,
            })
            .collect(),
        }];
        write_spreadsheet_xlsx(&path, &export).unwrap();
        let mut book = crate::spreadsheet::open_calamine_workbook(&path).unwrap();
        let range = book.worksheet_range("Spreadsheet").unwrap();
        assert_eq!(range.get_value((1, 1)), Some(&calamine::Data::Float(0.375)));
        assert_eq!(
            range.get_value((1, 2)),
            Some(&calamine::Data::Float(-0.001))
        );
        assert_eq!(
            range.get_value((1, 3)),
            Some(&calamine::Data::String("00123".into()))
        );
        let mut zip = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
        let mut styles = String::new();
        zip.by_name("xl/styles.xml")
            .unwrap()
            .read_to_string(&mut styles)
            .unwrap();
        assert!(styles.contains("0.0%"));
        assert!(styles.contains("0.000%"));
    }

    /// Save writes the document's own file once the model knows it, asks for
    /// a workbook name for a CSV, and never takes a path the webview made up.
    #[test]
    fn save_writes_the_documents_own_file_and_tracks_what_is_unsaved() {
        use crate::spreadsheet::ops::SpreadsheetModelOperation;
        use crate::storage::spreadsheet_model::{delete_model, model_has_unsaved_changes};
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        let import = |path: &Path| {
            crate::spreadsheet::import_spreadsheet_file_streaming(
                crate::spreadsheet::SpreadsheetFileImportRequest {
                    model_root: &dir.path().join("models"),
                    path,
                    project_id: None,
                    session_id: None,
                    title: "sales".into(),
                },
                &crate::spreadsheet::operation::SpreadsheetOperationContext::default(),
            )
            .unwrap()
            .unwrap()
            .model_id
        };
        let edit = |model_id: &str, value: i64| {
            crate::spreadsheet::apply_operations(
                model_id,
                "user",
                vec![SpreadsheetModelOperation::SetCell {
                    sheet: "sales".into(),
                    cell: "B2".into(),
                    value: Some(serde_json::json!(value)),
                    formula: None,
                }],
            )
            .unwrap();
        };
        let save = |model_id: &str, path: &Path| ArtifactModeExportRequest {
            title: "sales.csv".into(),
            source_path: Some(path.to_string_lossy().into_owned()),
            save_in_place: true,
            ..request("spreadsheet", "xlsx", Some(model_id))
        };
        let unsaved = |model_id: &str, path: &Path| {
            model_has_unsaved_changes(model_id, Some(&path.to_string_lossy())).unwrap()
        };

        let csv = dir.path().join("sales.csv");
        fs::write(&csv, "Item,Amount\nA,1\n").unwrap();
        let model_id = import(&csv);
        assert!(!unsaved(&model_id, &csv), "opening a file is not an edit");
        edit(&model_id, 2);
        assert!(unsaved(&model_id, &csv));
        export_artifact_mode_to_path(&csv, request("spreadsheet", "csv", Some(&model_id))).unwrap();
        assert!(
            unsaved(&model_id, &csv),
            "values-only export is not a workbook save"
        );
        assert!(model_has_unsaved_changes(&model_id, None).unwrap());
        // A CSV cannot hold the workbook: the first Save asks for a name.
        assert_eq!(save_destination(&save(&model_id, &csv)), None);
        assert_eq!(
            export_dialog_defaults(&save(&model_id, &csv), None),
            ("sales.xlsx".to_string(), Some(dir.path().to_path_buf()))
        );

        let workbook = dir.path().join("sales.xlsx");
        assert_eq!(
            save_destination(&save(&model_id, &workbook)),
            None,
            "a file the model never wrote is not its own"
        );
        let (_, message) = export_artifact_mode_to_path(&workbook, save(&model_id, &csv)).unwrap();
        assert_eq!(
            message,
            "Spreadsheet exported with formulas, formatting, comments, and provenance metadata.",
            "nothing is lost, so nothing is warned about"
        );
        assert!(!unsaved(&model_id, &workbook));
        assert!(
            unsaved(&model_id, &csv),
            "the CSV cannot hold workbook edits"
        );

        // From here on Save goes straight to the workbook.
        edit(&model_id, 3);
        assert!(unsaved(&model_id, &workbook));
        let request = save(&model_id, &workbook);
        assert_eq!(
            save_destination(&request).as_deref(),
            Some(workbook.as_path())
        );
        export_artifact_mode_to_path(&workbook, request.clone()).unwrap();
        assert!(!unsaved(&model_id, &workbook));
        assert_eq!(
            save_destination(&ArtifactModeExportRequest {
                save_in_place: false,
                ..request
            }),
            None,
            "Export always asks where"
        );

        // What was saved is what the next opening shows.
        let reopened = import(&workbook);
        let projection = crate::storage::spreadsheet_model::project_model(&reopened, None).unwrap();
        assert_eq!(projection.sheets[0].rows[1], ["A", "3"]);
        delete_model(&reopened).unwrap();
        delete_model(&model_id).unwrap();
    }

    #[test]
    fn cancellation_is_advertised_only_by_checkpointed_exporters() {
        assert!(export_supports_cancellation(&request(
            "spreadsheet",
            "xlsx",
            Some("model-1")
        )));
        assert!(export_supports_cancellation(&request(
            "spreadsheet",
            "csv",
            Some("model-1")
        )));
        assert!(!export_supports_cancellation(&request(
            "spreadsheet",
            "xlsx",
            None
        )));
        assert!(!export_supports_cancellation(&request(
            "word", "docx", None
        )));
        assert!(!export_supports_cancellation(&request("word", "pdf", None)));
        assert!(!export_supports_cancellation(&request(
            "slides", "pptx", None
        )));
    }

    /// GlassSlides saves decks through its own transactions. Workbench
    /// export has no slides writer, so a slides request, including one from
    /// an older frontend that still sends the removed `slides` text body,
    /// gets the generic refusal and writes nothing.
    #[test]
    fn slides_export_is_refused_without_writing_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("deck.pptx");
        let legacy: ArtifactModeExportRequest = serde_json::from_value(serde_json::json!({
            "kind": "slides",
            "title": "Deck",
            "format": "pptx",
            "slides": [{ "title": "Revenue bridge", "bullets": ["Growth"], "notes": [] }],
        }))
        .unwrap();
        for request in [request("slides", "pptx", None), legacy] {
            assert_eq!(
                export_artifact_mode_to_path(&path, request).unwrap_err(),
                "slides export to pptx is not available yet."
            );
            assert!(!path.exists());
        }
    }

    #[test]
    fn a_rebuild_confirmation_answers_only_its_own_pending_export_once() {
        let chosen = PathBuf::from("/tmp/confirm-lock/copy.xlsx");
        assert!(take_pending_rebuild_consent("confirm-lock-never-refused").is_err());
        PENDING_REBUILD_CONSENTS
            .lock()
            .insert("confirm-lock-1".to_string(), chosen.clone());
        assert!(take_pending_rebuild_consent("confirm-lock-2").is_err());
        assert_eq!(
            take_pending_rebuild_consent("confirm-lock-1").unwrap(),
            chosen
        );
        assert!(
            take_pending_rebuild_consent("confirm-lock-1").is_err(),
            "a confirmation is spent by the export it confirms"
        );
    }

    #[test]
    fn explorer_paths_drop_the_windows_verbatim_prefix() {
        assert_eq!(
            explorer_compatible_path(Path::new(r"\\?\C:\Users\jon\memo.pdf")),
            PathBuf::from(r"C:\Users\jon\memo.pdf")
        );
        assert_eq!(
            explorer_compatible_path(Path::new(r"\\?\UNC\server\share\memo.pdf")),
            PathBuf::from(r"\\server\share\memo.pdf")
        );
    }
}
