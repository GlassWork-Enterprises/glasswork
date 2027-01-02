mod spreadsheetml;

use calamine::{Data, Reader};
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_dialog::DialogExt;

use crate::spreadsheet::a1::{column_label_zero_based, parse_cell_ref};
use crate::spreadsheet::operation::{
    SpreadsheetCancellationToken, SpreadsheetOperationContext, SpreadsheetOperationLimits,
};
use crate::spreadsheet::ops::SpreadsheetCellStyle;
use crate::storage::spreadsheet_model::{SpreadsheetModelProjection, SpreadsheetNamedRange};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactModeImportRequest {
    pub kind: String,
    pub path: String,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub import_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactModeImportCancelRequest {
    pub import_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactModeCreateRequest {
    pub kind: String,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactModeImportResponse {
    pub kind: String,
    pub path: String,
    pub title: String,
    pub format: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub converted_from: Option<String>,
    pub text_preview: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spreadsheet: Option<ImportedSpreadsheetModel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub document: Option<ImportedDocumentModel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slides: Option<ImportedSlidesModel>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedSpreadsheetModel {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duckdb_path: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provenance_metadata: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provenance_sources: Vec<ImportedSpreadsheetSource>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub named_ranges: Vec<SpreadsheetNamedRange>,
    pub sheets: Vec<ImportedSpreadsheetSheet>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedSpreadsheetSource {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_id: Option<String>,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uri: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excerpt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retrieved_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedSpreadsheetSheet {
    pub name: String,
    pub rows: Vec<Vec<String>>,
    #[serde(default)]
    pub formulas: BTreeMap<String, String>,
    #[serde(default)]
    pub number_formats: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cell_styles: BTreeMap<String, SpreadsheetCellStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_row: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_column: Option<usize>,
    #[serde(default)]
    pub frozen_rows: usize,
    #[serde(default)]
    pub frozen_columns: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedDocumentModel {
    pub paragraphs: Vec<String>,
    pub page_count: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedSlidesModel {
    pub slides: Vec<ImportedSlideModel>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedSlideModel {
    pub number: usize,
    pub title: String,
    pub body: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ArtifactModeImportProgressEvent {
    import_id: String,
    path: String,
    status: String,
    stage: String,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    processed_items: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    total_items: Option<usize>,
    can_cancel: bool,
}

static IMPORT_CANCELLATIONS: Lazy<Mutex<HashMap<String, SpreadsheetCancellationToken>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

#[derive(Clone)]
struct ImportControl {
    app: AppHandle,
    import_id: String,
    path: String,
    cancelled: SpreadsheetCancellationToken,
}

impl ImportControl {
    fn emit(
        &self,
        status: &str,
        stage: &str,
        message: impl Into<String>,
        processed_items: Option<usize>,
        total_items: Option<usize>,
        can_cancel: bool,
    ) {
        if let Err(error) = self.app.emit(
            "workbench:import_progress",
            ArtifactModeImportProgressEvent {
                import_id: self.import_id.clone(),
                path: self.path.clone(),
                status: status.to_string(),
                stage: stage.to_string(),
                message: message.into(),
                processed_items,
                total_items,
                can_cancel,
            },
        ) {
            tracing::warn!(
                target: "workbench",
                "could not emit import progress for {}: {error}",
                self.import_id
            );
        }
    }

    fn progress(
        &self,
        stage: &str,
        message: impl Into<String>,
        processed_items: Option<usize>,
        total_items: Option<usize>,
    ) -> Result<(), String> {
        self.check_cancelled()?;
        self.emit(
            "running",
            stage,
            message,
            processed_items,
            total_items,
            true,
        );
        Ok(())
    }

    fn check_cancelled(&self) -> Result<(), String> {
        if self.cancelled.is_cancelled() {
            Err("Workbench import cancelled.".to_string())
        } else {
            Ok(())
        }
    }

    /// Adapt the Workbench event boundary to the runtime-neutral spreadsheet
    /// control contract. The callback captures only adapter state; no Tauri
    /// type crosses into the spreadsheet module.
    fn operation_context(&self) -> SpreadsheetOperationContext {
        let app = self.app.clone();
        let import_id = self.import_id.clone();
        let path = self.path.clone();
        SpreadsheetOperationContext::new(
            self.cancelled.clone(),
            SpreadsheetOperationLimits::default(),
        )
        .with_progress(move |progress| {
            if let Err(error) = app.emit(
                "workbench:import_progress",
                ArtifactModeImportProgressEvent {
                    import_id: import_id.clone(),
                    path: path.clone(),
                    status: "running".to_string(),
                    stage: progress.phase.as_str().to_string(),
                    message: progress.message,
                    processed_items: progress.completed.and_then(|value| value.try_into().ok()),
                    total_items: progress.total.and_then(|value| value.try_into().ok()),
                    can_cancel: true,
                },
            ) {
                tracing::warn!(
                    target: "workbench",
                    "could not emit import progress for {import_id}: {error}"
                );
            }
        })
    }
}

pub(crate) async fn import(
    app: AppHandle,
    request: ArtifactModeImportRequest,
) -> Result<ArtifactModeImportResponse, String> {
    let control = request.import_id.as_ref().and_then(|import_id| {
        let import_id = import_id.trim();
        if import_id.is_empty() {
            return None;
        }
        let cancelled = SpreadsheetCancellationToken::default();
        IMPORT_CANCELLATIONS
            .lock()
            .insert(import_id.to_string(), cancelled.clone());
        Some(ImportControl {
            app: app.clone(),
            import_id: import_id.to_string(),
            path: request.path.clone(),
            cancelled,
        })
    });
    if let Some(control) = &control {
        control.emit(
            "running",
            "opening",
            format!(
                "Opening {}…",
                Path::new(&request.path)
                    .file_name()
                    .and_then(|value| value.to_str())
                    .unwrap_or(&request.path)
            ),
            None,
            None,
            true,
        );
    }
    let result = import_inner(app, request, control.as_ref()).await;
    if let Some(control) = &control {
        match &result {
            Ok(_) => control.emit(
                "completed",
                "completed",
                "Import complete.",
                None,
                None,
                false,
            ),
            Err(error) if error == "Workbench import cancelled." => control.emit(
                "cancelled",
                "cancelled",
                "Import cancelled.",
                None,
                None,
                false,
            ),
            Err(_) => control.emit(
                "failed",
                "failed",
                "Import failed. You can retry without choosing the file again.",
                None,
                None,
                false,
            ),
        }
        IMPORT_CANCELLATIONS.lock().remove(&control.import_id);
    }
    result
}

pub(crate) fn cancel(request: ArtifactModeImportCancelRequest) -> Result<(), String> {
    let import_id = request.import_id.trim();
    if import_id.is_empty() {
        return Err("importId is required.".to_string());
    }
    if let Some(cancelled) = IMPORT_CANCELLATIONS.lock().get(import_id) {
        cancelled.cancel();
    }
    Ok(())
}

async fn import_inner(
    app: AppHandle,
    mut request: ArtifactModeImportRequest,
    control: Option<&ImportControl>,
) -> Result<ArtifactModeImportResponse, String> {
    if let Some(control) = control {
        control.check_cancelled()?;
    }
    let mut path = PathBuf::from(&request.path);
    validate_import_type(&request.kind, &path)?;
    if !path.exists() {
        return Err(format!("Document file does not exist: {}", path.display()));
    }
    // One probe before any format's reader, so a macOS privacy block reads
    // the same for every kind instead of as each reader's raw EPERM.
    std::fs::File::open(&path).map_err(|error| {
        format!(
            "Could not open {}: {}",
            path.display(),
            crate::utils::describe_read_error(&error)
        )
    })?;
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if request.kind == "word" && crate::image_preview::is_image_extension(&extension) {
        return import_image(request).await;
    }
    if request.kind == "word" && extension == "pdf" {
        let response = import_pdf(request).await?;
        if let Some(control) = control {
            control.check_cancelled()?;
        }
        return Ok(response);
    }
    if request.kind == "spreadsheet" {
        let (converted_from, conversion_message) = if extension == "xls" {
            let operation = control
                .map(ImportControl::operation_context)
                .unwrap_or_default();
            let model_root = app
                .path()
                .app_data_dir()
                .map_err(|error| format!("Failed to locate app data directory: {error}"))?
                .join("artifacts")
                .join("spreadsheet-models");
            let converted = if let Some(model_id) = request
                .model_id
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                if !crate::storage::spreadsheet_model::model_has_artifact_path(
                    model_id,
                    &request.path,
                )
                .map_err(|error| error.to_string())?
                {
                    return Err("The spreadsheet model does not belong to this XLS file.".into());
                }
                export_legacy_xls_model(model_id, &path, &operation, |_| Ok(()))?
            } else {
                convert_legacy_xls_to_xlsx(&model_root, &path, &operation, |_| Ok(()))?
            };
            let original = std::mem::replace(
                &mut request.path,
                converted.path.to_string_lossy().into_owned(),
            );
            request.model_id = None;
            path = converted.path;
            (Some(original), converted.message)
        } else {
            (None, String::new())
        };
        if let Some(model_id) = request
            .model_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned)
        {
            if !crate::storage::spreadsheet_model::model_has_artifact_path(&model_id, &request.path)
                .map_err(|error| format!("Could not validate spreadsheet model handoff: {error}"))?
            {
                return Err(format!(
                    "Spreadsheet model {model_id} is not the source of or exporter for {}.",
                    path.display()
                ));
            }
            let mut response = response_from_text(request, String::new());
            bind_existing_spreadsheet_model(&app, &mut response, &model_id)?;
            if let Some(control) = control {
                control.check_cancelled()?;
            }
            return Ok(response);
        }

        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        if matches!(extension.as_str(), "xlsx" | "xlsm" | "csv" | "tsv") {
            let operation = control
                .map(ImportControl::operation_context)
                .unwrap_or_default();
            let app_data_dir = app
                .path()
                .app_data_dir()
                .map_err(|error| format!("Failed to locate app data directory: {error}"))?;
            let model_root = app_data_dir.join("artifacts").join("spreadsheet-models");
            let title = path
                .file_name()
                .and_then(|value| value.to_str())
                .unwrap_or(&request.path)
                .to_string();
            if let Some(created) = crate::spreadsheet::import_spreadsheet_file_streaming(
                crate::spreadsheet::SpreadsheetFileImportRequest {
                    model_root: &model_root,
                    path: &path,
                    project_id: None,
                    session_id: None,
                    title: title.clone(),
                },
                &operation,
            )
            .map_err(map_stream_import_error)?
            {
                let mut response =
                    finish_streamed_import(&app, request, title, extension, created, &operation)?;
                if converted_from.is_some() {
                    response.summary = format!("Converted XLS to XLSX. The original XLS is unchanged. Original formatting, charts, macros and other workbook features are not retained. {conversion_message}").trim_end().to_owned();
                    response.converted_from = converted_from;
                }
                return Ok(response);
            }
        }
    }

    let text = if request.kind == "spreadsheet" && is_binary_workbook_path(&path) {
        String::new()
    } else {
        crate::document_extract::extract_local_document_fallback(&request.path)
            .await
            .map_err(|error| format!("Could not import document model: {error}"))?
    };
    if let Some(control) = control {
        control.check_cancelled()?;
    }
    let spreadsheet_override = if request.kind == "spreadsheet" && is_binary_workbook_path(&path) {
        Some(parse_spreadsheet_workbook_model_with_progress(
            &request.path,
            None,
            |stage, message, processed, total| {
                if let Some(control) = control {
                    control.progress(stage, message, processed, total)?;
                }
                Ok(())
            },
        )?)
    } else {
        None
    };
    let mut response = response_from_text_with_spreadsheet(request, text, spreadsheet_override);
    if response.kind == "spreadsheet" {
        materialize_spreadsheet_model(&app, &mut response, control)?;
    }
    Ok(response)
}

#[derive(Debug)]
pub(crate) struct LegacyXlsConversion {
    pub path: PathBuf,
    pub message: String,
}

/// Convert legacy BIFF or SpreadsheetML through the normal model/export path, then discard
/// the temporary model. Callers import the returned XLSX as their live source.
pub(crate) fn convert_legacy_xls_to_xlsx(
    model_root: &Path,
    source: &Path,
    context: &SpreadsheetOperationContext,
    validate: impl FnMut(&Path) -> Result<(), String>,
) -> Result<LegacyXlsConversion, String> {
    use crate::spreadsheet::operation::SpreadsheetOperationPhase;
    use crate::storage::spreadsheet_model::{
        self, SpreadsheetModelCreateInput, SpreadsheetModelSheetInput,
    };
    if !source
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("xls"))
    {
        return Err("Legacy spreadsheet conversion requires an XLS source.".into());
    }
    let path = source.to_string_lossy();
    let imported = parse_spreadsheet_workbook_model_with_progress(
        &path,
        None,
        |_, message, completed, total| {
            context
                .report(
                    SpreadsheetOperationPhase::Parsing,
                    completed.map(|value| value as u64),
                    total.map(|value| value as u64),
                    message,
                )
                .map_err(map_stream_import_error)
        },
    )?;
    context.checkpoint().map_err(map_stream_import_error)?;
    let input = SpreadsheetModelCreateInput {
        project_id: None,
        session_id: None,
        title: source
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        // A conversion-only model must never participate in source affinity:
        // another opener could otherwise borrow it just before cleanup.
        source_path: None,
        format: "xls".into(),
        sheets: imported
            .sheets
            .into_iter()
            .map(|sheet| SpreadsheetModelSheetInput {
                name: sheet.name,
                rows: sheet.rows,
                formulas: sheet.formulas,
                number_formats: sheet.number_formats,
                start_row: sheet.start_row,
                start_column: sheet.start_column,
            })
            .collect(),
        sources: Vec::new(),
        imported_metadata: imported.provenance_metadata,
    };
    let created = spreadsheet_model::create_model_with_styles_and_progress(
        model_root,
        input,
        &BTreeMap::new(),
        &mut |_| context.checkpoint().map_err(map_stream_import_error),
    )
    .map_err(map_stream_import_error)?;
    let result = export_legacy_xls_model(&created.model_id, source, context, validate);
    if let Err(error) = spreadsheet_model::delete_model(&created.model_id) {
        tracing::warn!(
            "Could not clean up temporary XLS conversion model {}: {error}",
            created.model_id
        );
    }
    result
}

fn export_legacy_xls_model(
    model_id: &str,
    source: &Path,
    context: &SpreadsheetOperationContext,
    mut validate: impl FnMut(&Path) -> Result<(), String>,
) -> Result<LegacyXlsConversion, String> {
    context.checkpoint().map_err(map_stream_import_error)?;
    if crate::storage::spreadsheet_model::get_model_record(model_id)
        .map_err(|error| error.to_string())?
        .truncated
    {
        return Err("A partial spreadsheet model cannot be converted to XLSX. Import the original XLS file directly to convert the complete workbook.".into());
    }
    crate::spreadsheet::warm_session(model_id).map_err(|error| error.to_string())?;
    let target = crate::spreadsheet::export::versioned_default_export_path(
        &source.to_string_lossy(),
        "xlsx",
    );
    // Refuse a blocked destination before the exporter creates its staging
    // file; publication still validates every collision-resolved candidate.
    validate(&target)?;
    crate::spreadsheet::export::export_model_artifact(
        &target,
        crate::spreadsheet::export::ModelExportRequest {
            model_id,
            snapshot_id: None,
            sheet_name: None,
            format: "xlsx",
            confirm_rebuild: false,
        },
        crate::storage::artifact_versions::ArtifactPublication::NewVersion,
        context,
        validate,
    )
    .map(|receipt| LegacyXlsConversion {
        path: receipt.path,
        message: receipt.calculation_note.trim().to_owned(),
    })
    .map_err(|error| error.to_string())
}

fn map_stream_import_error(error: impl std::fmt::Display) -> String {
    let message = error.to_string();
    if message.contains("spreadsheet_operation_cancelled") {
        "Workbench import cancelled.".to_string()
    } else {
        format!("Could not create spreadsheet model database: {message}")
    }
}

fn finish_streamed_import(
    app: &AppHandle,
    request: ArtifactModeImportRequest,
    title: String,
    format: String,
    created: crate::storage::spreadsheet_model::SpreadsheetModelCreated,
    operation: &SpreadsheetOperationContext,
) -> Result<ArtifactModeImportResponse, String> {
    if let Err(error) = operation.report(
        crate::spreadsheet::operation::SpreadsheetOperationPhase::Calculating,
        None,
        None,
        "Preparing formulas for fast editing",
    ) {
        let _ = crate::storage::spreadsheet_model::delete_model(&created.model_id);
        return Err(map_stream_import_error(error));
    }
    if let Err(error) = crate::glass_sheet::warm_session_and_emit(app, &created.model_id) {
        tracing::warn!(
            target: "spreadsheet",
            "streaming import warm-up failed for {}: {error}",
            created.model_id
        );
    }
    if let Err(error) = operation.checkpoint() {
        let _ = crate::storage::spreadsheet_model::delete_model(&created.model_id);
        return Err(map_stream_import_error(error));
    }
    operation.report_committed(
        Some(created.cell_count as u64),
        Some(created.cell_count as u64),
        "Workbook import complete",
    );
    let projection =
        crate::storage::spreadsheet_model::project_model(&created.model_id, Some(2_000))
            .map_err(|error| format!("Could not render spreadsheet model projection: {error}"))?;
    Ok(ArtifactModeImportResponse {
        kind: "spreadsheet".to_string(),
        path: request.path,
        title,
        format,
        summary: format!(
            "Imported workbook model into a queryable spreadsheet database with {} sheet(s) and {} populated cell(s).{}",
            created.sheet_count,
            created.cell_count,
            crate::storage::spreadsheet_model::model_import_warnings(&created.model_id)
                .ok()
                .and_then(|warnings| unclear_dates_notice(&warnings))
                .map(|notice| format!(" {notice}"))
                .unwrap_or_default()
        ),
        converted_from: None,
        text_preview: String::new(),
        spreadsheet: Some(imported_spreadsheet_from_projection(projection, false)),
        document: None,
        slides: None,
    })
}

/// Tells the reader which date columns stayed text, and what settles them.
fn unclear_dates_notice(
    warnings: &[crate::sheet_core::ops::SpreadsheetImportWarning],
) -> Option<String> {
    let columns = warnings.iter().find_map(|warning| match warning {
        crate::sheet_core::ops::SpreadsheetImportWarning::UnclearTextDates { columns, .. } => {
            Some(columns)
        }
        _ => None,
    })?;
    let (last, rest) = columns.split_last()?;
    let subject = if rest.is_empty() {
        format!("column {last}")
    } else {
        format!("columns {} and {last}", rest.join(", "))
    };
    Some(format!(
        "The dates in {subject} are still text, because 03/04/2026 can mean March 4 or April 3. \
         Ask GlassWork to convert them, and say whether the day or the month comes first."
    ))
}

/// The blank documents Workbench can create, each in its one file type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlankDocument {
    Docx,
    Pdf,
    Spreadsheet,
    Presentation,
}

impl BlankDocument {
    fn from_kind(kind: &str) -> Result<Self, String> {
        match kind {
            "spreadsheet" => Ok(Self::Spreadsheet),
            "slides" => Ok(Self::Presentation),
            "docx" => Ok(Self::Docx),
            "pdf" => Ok(Self::Pdf),
            _ => Err(format!(
                "Could not create document model: {} is currently an unsupported blank document type within Workbench.",
                kind.to_ascii_uppercase()
            )),
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Self::Spreadsheet => "xlsx",
            Self::Presentation => "pptx",
            Self::Docx => "docx",
            Self::Pdf => "pdf",
        }
    }

    fn noun(self) -> &'static str {
        match self {
            Self::Spreadsheet => "spreadsheet",
            Self::Presentation => "presentation",
            Self::Docx => "document",
            Self::Pdf => "PDF",
        }
    }

    fn default_title(self) -> &'static str {
        match self {
            Self::Spreadsheet => "Untitled spreadsheet",
            Self::Presentation => "Untitled presentation",
            Self::Docx => "Untitled document",
            Self::Pdf => "Untitled PDF",
        }
    }
}

pub(crate) async fn create(
    app: AppHandle,
    request: ArtifactModeCreateRequest,
) -> Result<Option<ArtifactModeImportResponse>, String> {
    let blank = BlankDocument::from_kind(&request.kind)?;
    let extension = blank.extension();

    let selected = if crate::commands::smoke::smoke_ipc_enabled() {
        // Packaged smoke-IPC mode (GLASSWORK_SMOKE_IPC=1, CI only): no
        // user is present to drive the native save dialog, so the scratch
        // document lands under app-data. Everything else — the blank
        // document write, materialization, projection — stays the real
        // create path the smoke exists to exercise.
        let app_data_dir = app
            .path()
            .app_data_dir()
            .map_err(|error| format!("Could not resolve the app-data directory: {error}"))?;
        std::fs::create_dir_all(&app_data_dir)
            .map_err(|error| format!("Could not create the app-data directory: {error}"))?;
        let millis = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis())
            .unwrap_or_default();
        app_data_dir.join(format!("smoke-ipc-scratch-{millis}.{extension}"))
    } else {
        let project_directory = request
            .project_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .and_then(|project_id| {
                crate::storage::projects::get_project(project_id)
                    .ok()
                    .flatten()
            })
            .map(|project| PathBuf::from(project.working_directory))
            .filter(|path| !path.as_os_str().is_empty() && path.is_dir());
        let preset_directory = match project_directory {
            Some(path) => path,
            None => crate::commands::projects::ensure_default_project_root()?,
        };
        let suggested_title = request
            .title
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(blank.default_title());
        let suggested_name = if suggested_title
            .to_ascii_lowercase()
            .ends_with(&format!(".{extension}"))
        {
            suggested_title.to_string()
        } else {
            format!("{suggested_title}.{extension}")
        };
        let dialog_app = app.clone();
        let selected = tauri::async_runtime::spawn_blocking(move || {
            dialog_app
                .dialog()
                .file()
                .set_directory(preset_directory)
                .set_file_name(suggested_name)
                .add_filter(extension.to_ascii_uppercase(), &[extension])
                .blocking_save_file()
        })
        .await
        .map_err(|error| format!("Save dialog failed: {error}"))?;
        let Some(selected) = selected else {
            return Ok(None);
        };
        selected
            .into_path()
            .map_err(|error| format!("Save location is not a local file path: {error}"))?
    };
    let path = blank_destination(selected, blank)?;

    match blank {
        BlankDocument::Spreadsheet => create_blank_spreadsheet(&app, &path).map(Some),
        BlankDocument::Presentation => create_blank_presentation(&path).map(Some),
        BlankDocument::Docx | BlankDocument::Pdf => create_blank_word(&path, blank).map(Some),
    }
}

/// The path a blank `document` is written to: the chosen path, given the
/// document's extension when it has none. A path with another extension, or
/// one that already exists, is refused — creation never overwrites a file.
fn blank_destination(mut path: PathBuf, document: BlankDocument) -> Result<PathBuf, String> {
    let extension = document.extension();
    let noun = document.noun();
    if path.extension().and_then(|value| value.to_str()).is_none() {
        path.set_extension(extension);
    }
    if !path
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case(extension))
    {
        return Err(format!(
            "Blank Workbench {noun}s must use the .{extension} file type."
        ));
    }
    if path.exists() {
        return Err(format!(
            "{} already exists. Choose a new name or import the existing {noun}.",
            path.display()
        ));
    }
    Ok(path)
}

fn create_blank_word(
    path: &Path,
    blank: BlankDocument,
) -> Result<ArtifactModeImportResponse, String> {
    use crate::storage::artifact_versions::{publish_artifact_with, ArtifactPublication};
    let (path, ()) = publish_artifact_with(path, ArtifactPublication::NewVersion, |staging| {
        if blank == BlankDocument::Pdf {
            crate::document_extract::create_text_pdf(staging, "", "")?;
        } else {
            let document =
                crate::glass_docx::DocxDocument::create(&crate::glass_docx::DocxCreateSpec {
                    paragraphs: vec![crate::glass_docx::DocxNewParagraph {
                        text: String::new(),
                        style: None,
                    }],
                    ..Default::default()
                })?;
            std::fs::write(staging, document.source_bytes())
                .map_err(|error| format!("Could not write DOCX: {error}"))?;
        }
        Ok(())
    })?;
    Ok(response_from_text(
        ArtifactModeImportRequest {
            kind: "word".into(),
            path: path.to_string_lossy().into_owned(),
            model_id: None,
            import_id: None,
        },
        String::new(),
    ))
}

fn create_blank_spreadsheet(
    app: &AppHandle,
    path: &Path,
) -> Result<ArtifactModeImportResponse, String> {
    write_blank_spreadsheet(path)?;

    let path_text = path.to_string_lossy().into_owned();
    let import_request = ArtifactModeImportRequest {
        kind: "spreadsheet".to_string(),
        path: path_text,
        model_id: None,
        import_id: None,
    };
    let mut response = response_from_text(import_request, String::new());
    response.spreadsheet = Some(ImportedSpreadsheetModel {
        model_id: None,
        snapshot_id: None,
        duckdb_path: None,
        provenance_metadata: BTreeMap::new(),
        provenance_sources: Vec::new(),
        named_ranges: Vec::new(),
        sheets: vec![ImportedSpreadsheetSheet {
            name: "Sheet1".to_string(),
            rows: Vec::new(),
            formulas: BTreeMap::new(),
            number_formats: BTreeMap::new(),
            cell_styles: BTreeMap::new(),
            start_row: Some(1),
            start_column: Some(1),
            frozen_rows: 0,
            frozen_columns: 0,
        }],
        truncated: false,
    });
    materialize_spreadsheet_model(app, &mut response, None)?;
    response.summary = "Created a blank XLSX spreadsheet in Workbench.".to_string();
    Ok(response)
}

/// Write a one-slide deck titled after the file stem through the same
/// retained engine the agent creates decks with, and describe it the way an
/// import of that file would. The core refuses an empty title, so a blank
/// stem falls back to the default title.
fn create_blank_presentation(path: &Path) -> Result<ArtifactModeImportResponse, String> {
    let title = path
        .file_stem()
        .and_then(|value| value.to_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(BlankDocument::Presentation.default_title());
    let document =
        crate::glass_slides::SlidesDocument::create(&[crate::glass_slides::SlidesCreateSlide {
            title: title.to_string(),
            bullets: Vec::new(),
            notes: Vec::new(),
        }])?;
    crate::utils::write_file_atomically(path, document.source_bytes())?;
    let import_request = ArtifactModeImportRequest {
        kind: "slides".to_string(),
        path: path.to_string_lossy().into_owned(),
        model_id: None,
        import_id: None,
    };
    let mut response = response_from_text(import_request, document.plain_text()?);
    response.summary = "Created a blank PPTX presentation in Workbench.".to_string();
    Ok(response)
}

fn bind_existing_spreadsheet_model(
    app: &AppHandle,
    response: &mut ArtifactModeImportResponse,
    model_id: &str,
) -> Result<(), String> {
    if crate::storage::spreadsheet_model::needs_chart_import_repair(model_id).unwrap_or(false) {
        if let Some(package) = crate::storage::spreadsheet_model::model_source_package(model_id)
            .map_err(|error| format!("Could not inspect retained spreadsheet package: {error}"))?
        {
            match crate::spreadsheet::read_xlsx_workbook_features(Path::new(&package)) {
                Ok(features) => {
                    if let Err(error) =
                        crate::storage::spreadsheet_model::repair_legacy_imported_charts(
                            model_id,
                            &features.charts,
                        )
                    {
                        tracing::warn!(
                            target: "spreadsheet",
                            "existing-model chart import repair failed for {model_id}: {error}"
                        );
                    }
                }
                Err(error) => tracing::warn!(
                    target: "spreadsheet",
                    "could not read retained charts for legacy model {model_id}: {error}"
                ),
            }
        }
    }
    if let Err(error) = crate::glass_sheet::warm_session_and_emit(app, model_id) {
        tracing::warn!(
            target: "spreadsheet",
            "existing-model Workbench handoff warm-up failed for {model_id}: {error}"
        );
    }
    let projection = crate::storage::spreadsheet_model::project_model(model_id, Some(2000))
        .map_err(|error| format!("Could not project existing spreadsheet model: {error}"))?;
    let truncated = crate::storage::spreadsheet_model::get_model_record(model_id)
        .map_err(|error| format!("Could not inspect existing spreadsheet model: {error}"))?
        .truncated;
    let sheet_count = projection.sheets.len();
    let cell_count = projection
        .sheets
        .iter()
        .map(|sheet| sheet.rows.len())
        .sum::<usize>();
    response.spreadsheet = Some(imported_spreadsheet_from_projection(projection, truncated));
    response.summary = format!(
        "Bound the existing live spreadsheet model to Workbench with {sheet_count} sheet(s) and {cell_count} projected row(s); no file re-import was performed."
    );
    Ok(())
}

fn materialize_spreadsheet_model(
    app: &AppHandle,
    response: &mut ArtifactModeImportResponse,
    control: Option<&ImportControl>,
) -> Result<(), String> {
    let Some(spreadsheet) = response.spreadsheet.take() else {
        return Ok(());
    };
    let ImportedSpreadsheetModel {
        mut sheets,
        provenance_metadata,
        provenance_sources,
        named_ranges: _,
        truncated,
        ..
    } = spreadsheet;
    let imported_cell_styles = sheets
        .iter_mut()
        .map(|sheet| (sheet.name.clone(), std::mem::take(&mut sheet.cell_styles)))
        .filter(|(_, styles)| !styles.is_empty())
        .collect::<BTreeMap<_, _>>();
    let app_data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| format!("Failed to locate app data directory: {error}"))?;
    let model_root = app_data_dir.join("artifacts").join("spreadsheet-models");
    if let Some(control) = control {
        control.progress(
            "materializing",
            "Building the local spreadsheet model…",
            None,
            None,
        )?;
    }
    let mut input = crate::storage::spreadsheet_model::SpreadsheetModelCreateInput {
        project_id: None,
        session_id: None,
        title: response.title.clone(),
        source_path: Some(response.path.clone()),
        format: response.format.clone(),
        sheets: sheets
            .into_iter()
            .map(
                |sheet| crate::storage::spreadsheet_model::SpreadsheetModelSheetInput {
                    name: sheet.name,
                    rows: sheet.rows,
                    formulas: sheet.formulas,
                    number_formats: sheet.number_formats,
                    start_row: sheet.start_row,
                    start_column: sheet.start_column,
                },
            )
            .collect(),
        sources: provenance_sources
            .into_iter()
            .map(
                |source| crate::storage::spreadsheet_model::SpreadsheetModelSourceInput {
                    source_id: source.source_id,
                    title: source.title,
                    uri: source.uri,
                    source_type: source.source_type,
                    anchor: None,
                    excerpt: source.excerpt,
                    retrieved_at: source.retrieved_at,
                },
            )
            .collect(),
        imported_metadata: provenance_metadata,
    };
    // This file was parsed for display rows above; typed formula caches
    // need one more streaming pass, run under this import's cancellable,
    // progress-reporting context rather than inside model creation.
    crate::spreadsheet::capture_legacy_formula_caches(
        &mut input,
        &control
            .map(ImportControl::operation_context)
            .unwrap_or_default(),
    )
    .map_err(map_stream_import_error)?;
    let created = if let Some(control) = control {
        let mut report =
            |progress: crate::storage::spreadsheet_model::SpreadsheetModelMaterializeProgress| {
                control.progress(
                    "materializing",
                    format!(
                        "Building the local model — sheet {} of {}",
                        progress.sheet_index + 1,
                        progress.sheet_count
                    ),
                    Some(progress.sheet_index + 1),
                    Some(progress.sheet_count),
                )
            };
        crate::storage::spreadsheet_model::create_model_with_styles_and_progress(
            &model_root,
            input,
            &imported_cell_styles,
            &mut report,
        )
    } else {
        crate::storage::spreadsheet_model::create_model_with_styles(
            &model_root,
            input,
            &imported_cell_styles,
        )
    }
    .map_err(|error| {
        let error = error.to_string();
        if error.contains("Workbench import cancelled.") {
            "Workbench import cancelled.".to_string()
        } else {
            format!("Could not create spreadsheet model database: {error}")
        }
    })?;
    if truncated {
        crate::storage::spreadsheet_model::mark_model_truncated(&created.model_id).map_err(
            |error| {
                format!("Could not record import truncation for the spreadsheet model: {error}")
            },
        )?;
    }
    if let Some(control) = control {
        if let Err(error) = control.progress(
            "calculating",
            "Preparing formulas for fast editing…",
            None,
            None,
        ) {
            let _ = crate::storage::spreadsheet_model::delete_model(&created.model_id);
            return Err(error);
        }
    }
    if let Err(error) = crate::glass_sheet::warm_session_and_emit(app, &created.model_id) {
        tracing::warn!(
            target: "spreadsheet",
            "import warm-up failed for {}: {error}",
            created.model_id
        );
    }
    if let Some(control) = control {
        if let Err(error) = control.progress(
            "projecting",
            "Preparing the first visible sheet…",
            None,
            None,
        ) {
            let _ = crate::storage::spreadsheet_model::delete_model(&created.model_id);
            return Err(error);
        }
    }
    let projection =
        crate::storage::spreadsheet_model::project_model(&created.model_id, Some(2000))
            .map_err(|error| format!("Could not render spreadsheet model projection: {error}"))?;
    if let Some(control) = control {
        if let Err(error) = control.check_cancelled() {
            let _ = crate::storage::spreadsheet_model::delete_model(&created.model_id);
            return Err(error);
        }
    }
    response.spreadsheet = Some(imported_spreadsheet_from_projection(projection, truncated));
    response.summary = if truncated {
        format!(
            "Imported a bounded partial view of this {} workbook. The original file remains complete.",
            response.format
        )
    } else {
        format!(
            "Imported {} workbook model into a queryable spreadsheet database with {} sheet(s) and {} populated cell(s).",
            response.format, created.sheet_count, created.cell_count
        )
    };
    Ok(())
}

/// An image opens as a durable Workbench session, so import pays for the
/// one host-side full pixel decode; later re-serves check the header only.
async fn import_image(
    request: ArtifactModeImportRequest,
) -> Result<ArtifactModeImportResponse, String> {
    let image_path = request.path.clone();
    let image = tauri::async_runtime::spawn_blocking(move || {
        crate::image_preview::read(&image_path, crate::image_preview::ImageCheck::FullDecode)
    })
    .await
    .map_err(|error| format!("Image import worker failed: {error}"))??;
    let mut response = response_from_text(request, String::new());
    response.summary = format!("Image preview · {} × {} pixels", image.width, image.height);
    response.document = None;
    Ok(response)
}

/// Opening a PDF reader does not require a searchable text projection.
/// OCR belongs to extraction/indexing, where an empty result can still be
/// an error; image-only PDFs remain valid Workbench documents.
async fn import_pdf(
    request: ArtifactModeImportRequest,
) -> Result<ArtifactModeImportResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        use crate::glass_pdf::PdfErrorKind;
        let (text, page_count, summary) =
            match crate::glass_pdf::open_file(Path::new(&request.path)) {
                Ok(document) => {
                    // The count loads no page; the reader's own open walks
                    // them all and reports one it cannot load.
                    let page_count = document.page_count();
                    let (text, note) = if document
                        .permissions()
                        .is_some_and(|permissions| permissions.extract)
                    {
                        match pdf_preview_text(&document) {
                            Ok(text) if !text.trim().is_empty() => (text, ""),
                            Ok(_) => (String::new(), " · No selectable text"),
                            Err(_) => (String::new(), " · Text preview unavailable"),
                        }
                    } else {
                        (String::new(), " · Text copying unavailable")
                    };
                    (
                        text,
                        Some(page_count),
                        format!("PDF preview · {page_count} page(s){note}"),
                    )
                }
                // The reader owns password entry and its unlocked handle; import
                // must not demand a password through the extraction fallback.
                Err(error) if error.kind == PdfErrorKind::PasswordRequired => (
                    String::new(),
                    None,
                    "PDF preview · Enter its password in the reader".to_string(),
                ),
                Err(error) if error.kind == PdfErrorKind::BackendUnavailable => {
                    return Err("GW-IMPORT-PDF-BACKEND-UNAVAILABLE".into());
                }
                Err(error) => return Err(format!("Could not open PDF in Workbench: {error}")),
            };
        let mut response = response_from_text(request, text);
        response.summary = summary;
        if let Some(document) = &mut response.document {
            document.page_count = page_count;
        }
        Ok(response)
    })
    .await
    .map_err(|error| format!("PDF import worker failed: {error}"))?
}

/// How much of an import's text its response keeps.
const IMPORT_PREVIEW_CHARS: usize = 1800;
const IMPORT_PREVIEW_PARAGRAPHS: usize = 80;

fn preview_paragraphs(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .take(IMPORT_PREVIEW_PARAGRAPHS)
}

/// A PDF's selectable text, page by page as `PdfDocument::plain_text` joins
/// it, up to the page that completes everything the response keeps: every
/// page only for a document holding less, so text that starts late is still
/// found. Reading all 378 pages of a report for this took 438 ms.
fn pdf_preview_text(
    document: &crate::glass_pdf::PdfDocument,
) -> Result<String, crate::glass_pdf::PdfError> {
    let mut text = String::new();
    for page_number in 1..=document.page_count() {
        if page_number > 1 {
            text.push('\n');
        }
        text.push_str(&document.text_layer(page_number)?.text);
        if text.chars().count() >= IMPORT_PREVIEW_CHARS
            && preview_paragraphs(&text).count() == IMPORT_PREVIEW_PARAGRAPHS
        {
            break;
        }
    }
    Ok(text)
}

pub(crate) fn response_from_text(
    request: ArtifactModeImportRequest,
    text: String,
) -> ArtifactModeImportResponse {
    response_from_text_with_spreadsheet(request, text, None)
}

pub(crate) fn response_from_text_with_spreadsheet(
    request: ArtifactModeImportRequest,
    text: String,
    spreadsheet_override: Option<ImportedSpreadsheetModel>,
) -> ArtifactModeImportResponse {
    let format = format_from_path(&request.path);
    let title = Path::new(&request.path)
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or(&request.path)
        .to_string();
    let text_preview = text.chars().take(IMPORT_PREVIEW_CHARS).collect::<String>();
    let summary = import_summary(&request.kind, &format, &text);
    let spreadsheet = (request.kind == "spreadsheet")
        .then(|| spreadsheet_override.unwrap_or_else(|| spreadsheet_model(&request.path, &text)));
    let document = (request.kind == "word").then(|| parse_document_import_model(&text, &format));
    let slides = (request.kind == "slides").then(|| parse_slides_import_model(&text));
    ArtifactModeImportResponse {
        kind: request.kind,
        path: request.path,
        title,
        format,
        summary,
        converted_from: None,
        text_preview,
        spreadsheet,
        document,
        slides,
    }
}

pub(crate) fn validate_import_type(kind: &str, path: &Path) -> Result<(), String> {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let supported = match kind {
        "spreadsheet" => matches!(
            extension.as_str(),
            "xlsx" | "xlsm" | "xls" | "xlsb" | "ods" | "csv" | "tsv"
        ),
        "word" => {
            matches!(extension.as_str(), "docx" | "docm" | "doc" | "rtf" | "pdf")
                || crate::image_preview::is_image_extension(&extension)
        }
        "slides" => matches!(extension.as_str(), "pptx" | "pptm" | "ppt" | "potx"),
        _ => false,
    };
    if supported {
        return Ok(());
    }
    let label = extension
        .split('.')
        .next()
        .filter(|value| !value.is_empty())
        .unwrap_or("This")
        .to_ascii_uppercase();
    Err(format!(
        "Could not import document model: {label} is currently an unsupported file type within Workbench."
    ))
}

pub(crate) fn is_binary_workbook_path(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|extension| extension.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("xlsx" | "xlsm" | "xls" | "xlsb" | "ods")
    )
}

pub(crate) fn write_blank_spreadsheet(path: &Path) -> Result<(), String> {
    let mut workbook = rust_xlsxwriter::Workbook::new();
    workbook
        .add_worksheet()
        .set_name("Sheet1")
        .map_err(|error| format!("Could not prepare blank spreadsheet: {error}"))?;
    workbook
        .save(path)
        .map_err(|error| format!("Could not create blank spreadsheet: {error}"))
}

pub(crate) fn spreadsheet_delimiter(path: &Path) -> Option<u8> {
    path.extension()
        .and_then(|extension| extension.to_str())
        .and_then(|extension| match extension.to_ascii_lowercase().as_str() {
            "csv" => Some(b','),
            "tsv" => Some(b'\t'),
            _ => None,
        })
}

pub(crate) fn spreadsheet_model(path: &str, text: &str) -> ImportedSpreadsheetModel {
    if let Some(delimiter) = spreadsheet_delimiter(Path::new(path)) {
        return parse_delimited_spreadsheet_import_model(text.as_bytes(), delimiter, None)
            .filter(|model| !model.sheets[0].rows.is_empty() || text.trim().is_empty())
            .unwrap_or_else(|| parse_spreadsheet_text(text));
    }
    parse_spreadsheet_workbook_model(path)
        .ok()
        .filter(|model| !model.sheets.is_empty())
        .unwrap_or_else(|| parse_spreadsheet_text(text))
}

pub fn parse_spreadsheet_workbook_model(path: &str) -> Result<ImportedSpreadsheetModel, String> {
    parse_spreadsheet_workbook_model_with_row_limit(path, None)
}

pub(crate) fn parse_spreadsheet_workbook_model_with_row_limit(
    path: &str,
    row_limit: Option<usize>,
) -> Result<ImportedSpreadsheetModel, String> {
    parse_spreadsheet_workbook_model_with_progress(path, row_limit, |_, _, _, _| Ok(()))
}

pub(crate) fn parse_spreadsheet_workbook_model_with_progress(
    path: &str,
    row_limit: Option<usize>,
    mut progress: impl FnMut(&str, String, Option<usize>, Option<usize>) -> Result<(), String>,
) -> Result<ImportedSpreadsheetModel, String> {
    let lower = path.to_ascii_lowercase();
    if !matches!(
        Path::new(&lower)
            .extension()
            .and_then(|value| value.to_str()),
        Some("xlsx" | "xlsm" | "xls" | "xlsb" | "ods")
    ) {
        return Err("Spreadsheet format does not expose workbook metadata.".to_string());
    }
    let is_xlsx_package = lower.ends_with(".xlsx") || lower.ends_with(".xlsm");
    let is_legacy_xls = lower.ends_with(".xls");
    if is_legacy_xls {
        if let Some(workbook) = spreadsheetml::read_if_xml(path, row_limit, &mut progress)? {
            return Ok(workbook);
        }
    }
    let manifest = if is_xlsx_package {
        crate::spreadsheet::xlsx_manifest::read_xlsx_manifest(Path::new(path))
            .map_err(|error| format!("Could not read GlassWork spreadsheet manifest: {error}"))?
    } else {
        None
    };
    let package_metadata = if is_xlsx_package {
        Some(crate::spreadsheet::read_xlsx_import_metadata_with_progress(
            Path::new(path),
            |sheet_index, sheet_count, sheet_name| {
                progress(
                    "workbook-metadata",
                    format!(
                        "Reading workbook details - sheet {} of {}: {}",
                        sheet_index + 1,
                        sheet_count,
                        sheet_name
                    ),
                    Some(sheet_index + 1),
                    Some(sheet_count),
                )
            },
        )?)
    } else {
        None
    };
    let package_formula_maps = package_metadata.as_ref().map(|value| &value.formula_maps);
    let package_number_format_maps = package_metadata
        .as_ref()
        .map(|value| &value.number_format_maps);
    let package_cell_style_maps = package_metadata
        .as_ref()
        .map(|value| &value.cell_style_maps);
    let workbook_features = package_metadata
        .as_ref()
        .map(|value| value.workbook_features.clone())
        .unwrap_or_default();
    let mut workbook = crate::spreadsheet::open_calamine_workbook(Path::new(path))
        .map_err(|error| format!("Could not open spreadsheet: {error}"))?;
    let sheet_names = workbook.sheet_names().to_vec();
    let sheet_count = sheet_names.len();
    let mut sheets = Vec::new();
    let mut provenance_metadata = manifest
        .as_ref()
        .map(parse_manifest_metadata)
        .unwrap_or_default();
    if let Some(manifest) = &manifest {
        crate::storage::spreadsheet_model::store_source_cells(&mut provenance_metadata, manifest)
            .map_err(|error| format!("Could not retain source citations: {error}"))?;
    }
    let mut provenance_sources = manifest
        .as_ref()
        .map(parse_manifest_sources)
        .unwrap_or_default();
    let mut truncated = false;
    let mut legacy_values = BTreeMap::new();
    let mut legacy_value_types = BTreeMap::new();
    if is_legacy_xls {
        use crate::spreadsheet::ops::{SheetVisibility, SpreadsheetImportWarning};
        let visibility = workbook
            .sheets_metadata()
            .iter()
            .map(|sheet| {
                let value = match sheet.visible {
                    calamine::SheetVisible::Visible => SheetVisibility::Visible,
                    calamine::SheetVisible::Hidden => SheetVisibility::Hidden,
                    calamine::SheetVisible::VeryHidden => SheetVisibility::VeryHidden,
                };
                (sheet.name.clone(), value)
            })
            .collect();
        crate::storage::spreadsheet_model::store_sheet_visibility(
            &mut provenance_metadata,
            &visibility,
        )
        .map_err(|error| format!("Could not retain sheet visibility: {error}"))?;
        crate::storage::spreadsheet_model::store_import_warnings(
            &mut provenance_metadata,
            &[SpreadsheetImportWarning::LegacyXls {}],
        )
        .map_err(|error| format!("Could not retain import warnings: {error}"))?;
    }

    if !is_xlsx_package && !is_legacy_xls {
        use crate::spreadsheet::ops::{CompatibilityImportReason, SpreadsheetImportWarning};
        let format = Path::new(&lower)
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_string();
        crate::storage::spreadsheet_model::store_import_warnings(
            &mut provenance_metadata,
            &[SpreadsheetImportWarning::CompatibilityImport {
                reason: CompatibilityImportReason::FormatWithoutStreamingReader { format },
            }],
        )
        .map_err(|error| format!("Could not retain import warnings: {error}"))?;
    }

    for (sheet_index, name) in sheet_names.into_iter().enumerate() {
        progress(
            "sheet-values",
            format!(
                "Reading cell values - sheet {} of {}: {}",
                sheet_index + 1,
                sheet_count,
                name
            ),
            Some(sheet_index + 1),
            Some(sheet_count),
        )?;
        let mut legacy = LegacyXlsCellMetadata::default();
        let cells = match read_spreadsheet_import_cells(
            &mut workbook,
            &name,
            is_legacy_xls.then_some(&mut legacy),
        ) {
            Ok(cells) => cells,
            Err(SheetReadError::OutOfBounds) => {
                return Err(format!(
                    "Sheet {name} has a cell that is outside XLSX worksheet bounds"
                ));
            }
            Err(SheetReadError::Unreadable(error)) => {
                if is_legacy_xls {
                    return Err(format!("Could not read XLS sheet {name}: {error}"));
                }
                if matches!(&workbook, calamine::Sheets::Xlsb(_)) {
                    return Err(format!("Could not read XLSB sheet {name}: {error}. Save the workbook as XLSX in Excel or LibreOffice and try again."));
                }
                sheets.push(ImportedSpreadsheetSheet {
                    name,
                    rows: vec![vec![format!("Could not read sheet: {error}")]],
                    formulas: BTreeMap::new(),
                    number_formats: BTreeMap::new(),
                    cell_styles: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                    frozen_rows: 0,
                    frozen_columns: 0,
                });
                continue;
            }
        };
        if is_xlsx_package {
            if let Some(((row, column), _)) = cells
                .iter()
                .find(|((row, column), _)| *row >= XLSX_MAX_ROWS || *column >= XLSX_MAX_COLUMNS)
            {
                return Err(format!(
                    "Cell {}{} is outside XLSX worksheet bounds",
                    column_label_zero_based(*column),
                    row + 1
                ));
            }
        }
        let is_metadata_sheet =
            is_glasswork_sources_sheet(&name) || is_glasswork_metadata_sheet(&name);
        let projected = project_spreadsheet_import_rows(
            &cells,
            package_metadata
                .as_ref()
                .and_then(|metadata| metadata.inline_string_overrides.get(&name)),
            if is_metadata_sheet { None } else { row_limit },
        )?;
        if is_glasswork_sources_sheet(&name) {
            if provenance_sources.is_empty() {
                provenance_sources.extend(parse_glasswork_sources_sheet(&projected.rows));
            }
            continue;
        }
        if is_glasswork_metadata_sheet(&name) {
            if provenance_metadata.is_empty() {
                provenance_metadata.extend(parse_glasswork_metadata_sheet(&projected.rows));
            }
            continue;
        }
        let start_row = projected.start_row;
        let start_column = projected.start_column;
        truncated |= projected.rows.len() < projected.total_rows;
        let rows = projected.rows;
        let first_imported_row = start_row + 1;
        let last_imported_row = first_imported_row.saturating_add(rows.len().saturating_sub(1));
        let is_imported_cell = |cell: &str| {
            // Calamine's value range excludes style-only cells and empty
            // worksheets. Full imports must retain their package metadata.
            row_limit.is_none()
                || parse_cell_ref(cell)
                    .is_some_and(|(_, row)| row >= first_imported_row && row <= last_imported_row)
        };
        let mut formulas = if let Some(package_formulas) =
            package_formula_maps.and_then(|formula_maps| formula_maps.get(&name))
        {
            // The package pass already includes shared/array formulas.
            // Calamine's formula Range would densify sparse coordinates.
            package_formulas.clone()
        } else if is_legacy_xls {
            let range = workbook
                .worksheet_formula(&name)
                .map_err(|error| format!("Could not read XLS formulas in {name}: {error}"))?;
            let source_formulas = spreadsheet_formula_map(&range);
            if let Some((cell, _)) = source_formulas
                .iter()
                .find(|(_, formula)| formula.starts_with("=Unrecognised formula for cell"))
            {
                return Err(format!("Could not read the XLS formula at {name}!{cell}. Save the workbook as XLSX in Excel or LibreOffice and try again."));
            }
            // The model represents errors through formulas. An error literal
            // preserves ISERROR/dependent-cell semantics for BIFF error
            // constants; an actual source formula always takes precedence.
            if let Some((cell, _)) = legacy.error_literals.iter().find(|(cell, formula)| {
                formula.as_str() == "=#DATA!" && !source_formulas.contains_key(*cell)
            }) {
                return Err(format!("The XLS error constant at {name}!{cell} is not supported. Recalculate and save the workbook as XLSX in Excel or LibreOffice and try again."));
            }
            let mut formulas = legacy.error_literals;
            formulas.extend(source_formulas);
            formulas
        } else {
            crate::spreadsheet::compatibility_formula_range(&mut workbook, &name)?
                .map(|range| spreadsheet_formula_map(&range))
                .unwrap_or_default()
        };
        formulas.retain(|cell, _| is_imported_cell(cell));
        let mut number_formats = package_number_format_maps
            .and_then(|format_maps| format_maps.get(&name))
            .cloned()
            .unwrap_or(legacy.number_formats);
        legacy.values.retain(|cell, _| is_imported_cell(cell));
        legacy.value_types.retain(|cell, _| is_imported_cell(cell));
        if !legacy.values.is_empty() {
            legacy_values.insert(name.clone(), legacy.values);
            legacy_value_types.insert(name.clone(), legacy.value_types);
        }
        number_formats.retain(|cell, _| is_imported_cell(cell));
        let mut cell_styles = package_cell_style_maps
            .and_then(|style_maps| style_maps.get(&name))
            .cloned()
            .unwrap_or_default();
        cell_styles.retain(|cell, _| is_imported_cell(cell));
        sheets.push(ImportedSpreadsheetSheet {
            number_formats,
            cell_styles,
            name: name.clone(),
            rows,
            formulas,
            start_row: Some(start_row + 1),
            start_column: Some(start_column + 1),
            frozen_rows: workbook_features
                .freeze_panes
                .get(&name)
                .map_or(0, |panes| panes.frozen_rows),
            frozen_columns: workbook_features
                .freeze_panes
                .get(&name)
                .map_or(0, |panes| panes.frozen_columns),
        });
    }

    if is_legacy_xls {
        provenance_metadata.insert(
            crate::storage::spreadsheet_model::FORMULA_CACHE_VALUES_METADATA_KEY.into(),
            serde_json::to_string(&legacy_values).map_err(|error| error.to_string())?,
        );
        provenance_metadata.insert(
            crate::storage::spreadsheet_model::CELL_VALUE_TYPES_METADATA_KEY.into(),
            serde_json::to_string(&legacy_value_types).map_err(|error| error.to_string())?,
        );
    }
    if let Some(metadata) = package_metadata.as_ref() {
        crate::storage::spreadsheet_model::store_sheet_visibility(
            &mut provenance_metadata,
            &metadata.sheet_visibility,
        )
        .map_err(|error| format!("Could not retain sheet visibility: {error}"))?;
        crate::storage::spreadsheet_model::store_import_warnings(
            &mut provenance_metadata,
            &metadata.import_warnings,
        )
        .map_err(|error| format!("Could not retain import warnings: {error}"))?;
    }
    crate::storage::spreadsheet_model::store_workbook_features(
        &mut provenance_metadata,
        &workbook_features,
    )
    .map_err(|error| format!("Could not retain workbook features: {error}"))?;
    let named_ranges = workbook_features
        .named_ranges
        .iter()
        .map(|named_range| SpreadsheetNamedRange {
            name: named_range.name.clone(),
            range_ref: named_range.range_ref.clone(),
            sheet_name: named_range
                .target_sheet_name
                .clone()
                .or_else(|| named_range.scope_sheet_name.clone())
                .or_else(|| sheets.first().map(|sheet| sheet.name.clone()))
                .unwrap_or_default(),
            scope_sheet_name: named_range.scope_sheet_name.clone(),
            hidden: named_range.hidden,
        })
        .collect();
    Ok(ImportedSpreadsheetModel {
        model_id: None,
        snapshot_id: None,
        duckdb_path: None,
        provenance_metadata,
        provenance_sources,
        named_ranges,
        sheets,
        truncated,
    })
}

pub(crate) fn imported_spreadsheet_from_projection(
    projection: SpreadsheetModelProjection,
    truncated: bool,
) -> ImportedSpreadsheetModel {
    ImportedSpreadsheetModel {
        model_id: Some(projection.model_id),
        snapshot_id: projection.snapshot_id,
        duckdb_path: Some(projection.duckdb_path),
        provenance_metadata: BTreeMap::new(),
        provenance_sources: Vec::new(),
        named_ranges: projection.named_ranges,
        truncated,
        sheets: projection
            .sheets
            .into_iter()
            .map(|sheet| ImportedSpreadsheetSheet {
                name: sheet.name,
                rows: sheet.rows,
                formulas: sheet.formulas,
                number_formats: BTreeMap::new(),
                cell_styles: BTreeMap::new(),
                start_row: sheet.start_row,
                start_column: sheet.start_column,
                frozen_rows: sheet.frozen_rows,
                frozen_columns: sheet.frozen_columns,
            })
            .collect(),
    }
}

fn parse_manifest_metadata(manifest: &Value) -> BTreeMap<String, String> {
    [
        "modelId",
        "snapshotId",
        "duckdbPath",
        "exportedAt",
        "sheetCount",
    ]
    .into_iter()
    .filter_map(|key| {
        let value = manifest.get(key)?;
        let text = match value {
            Value::String(value) => value.clone(),
            Value::Number(value) => value.to_string(),
            Value::Bool(value) => value.to_string(),
            Value::Null => String::new(),
            other => other.to_string(),
        };
        Some((key.to_string(), text))
    })
    .collect()
}

fn parse_manifest_sources(manifest: &Value) -> Vec<ImportedSpreadsheetSource> {
    manifest
        .get("sources")
        .and_then(Value::as_array)
        .map(|sources| {
            sources
                .iter()
                .filter_map(|source| {
                    let object = source.as_object()?;
                    let source_id = manifest_string_field(object, "id")
                        .or_else(|| manifest_string_field(object, "sourceId"));
                    let title = manifest_string_field(object, "title")
                        .or_else(|| source_id.clone())
                        .unwrap_or_else(|| "Imported source".to_string());
                    Some(ImportedSpreadsheetSource {
                        source_id,
                        title,
                        uri: manifest_string_field(object, "uri"),
                        source_type: manifest_string_field(object, "source_type")
                            .or_else(|| manifest_string_field(object, "sourceType")),
                        excerpt: manifest_string_field(object, "excerpt"),
                        retrieved_at: manifest_string_field(object, "retrieved_at")
                            .or_else(|| manifest_string_field(object, "retrievedAt")),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn manifest_string_field(object: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    object
        .get(key)
        .and_then(|value| match value {
            Value::String(value) => Some(value.trim().to_string()),
            Value::Number(value) => Some(value.to_string()),
            Value::Bool(value) => Some(value.to_string()),
            _ => None,
        })
        .filter(|value| !value.is_empty())
}

type SpreadsheetImportCell = ((usize, usize), String);

#[derive(Default)]
struct LegacyXlsCellMetadata {
    values: BTreeMap<String, Value>,
    value_types: BTreeMap<String, String>,
    number_formats: BTreeMap<String, String>,
    error_literals: BTreeMap<String, String>,
}

impl LegacyXlsCellMetadata {
    fn capture(&mut self, cell: String, value: &Data) -> Result<String, String> {
        let (scalar, format) = legacy_xls_scalar(value)?;
        let display = match &scalar {
            Value::String(text) => text.clone(),
            Value::Bool(boolean) => if *boolean { "TRUE" } else { "FALSE" }.into(),
            _ => scalar.to_string(),
        };
        let kind = if matches!(value, Data::Error(_)) {
            "e"
        } else {
            crate::storage::spreadsheet_grid::value_type_of_json(&scalar)
        };
        self.value_types.insert(cell.clone(), kind.into());
        self.values.insert(cell.clone(), scalar);
        if let Data::Error(error) = value {
            self.error_literals
                .insert(cell.clone(), format!("={error}"));
        }
        if let Some(format) = format {
            self.number_formats.insert(cell, format.into());
        }
        Ok(display)
    }
}
const XLSX_MAX_ROWS: usize = 1_048_576;
const XLSX_MAX_COLUMNS: usize = 16_384;

/// Calamine's Range is dense even for two cells at opposite worksheet
/// corners. Its XLSX cell reader keeps compatibility imports sparse all
/// the way to the preview window, independently of our OOXML reader.
enum SheetReadError {
    /// A cell past the last XLSX row or column: the workbook is refused.
    OutOfBounds,
    Unreadable(String),
}

impl From<String> for SheetReadError {
    fn from(error: String) -> Self {
        Self::Unreadable(error)
    }
}

impl From<calamine::XlsxError> for SheetReadError {
    fn from(error: calamine::XlsxError) -> Self {
        match error {
            calamine::XlsxError::ColumnNumberOverflow | calamine::XlsxError::RowNumberOverflow => {
                Self::OutOfBounds
            }
            error => Self::Unreadable(error.to_string()),
        }
    }
}

fn read_spreadsheet_import_cells<RS: std::io::Read + std::io::Seek>(
    workbook: &mut calamine::Sheets<RS>,
    name: &str,
    mut legacy: Option<&mut LegacyXlsCellMetadata>,
) -> Result<Vec<SpreadsheetImportCell>, SheetReadError> {
    if let calamine::Sheets::Xlsx(workbook) = workbook {
        let mut reader = workbook.worksheet_cells_reader(name)?;
        let mut cells = Vec::new();
        while let Some(cell) = reader.next_cell()? {
            let (row, column) = cell.get_position();
            let data: Data = cell.get_value().clone().into();
            // Explicit empty text still fixes the worksheet's origin and
            // preview extent. Only absent cells are omitted by Calamine.
            if !matches!(data, Data::Empty) {
                let text = spreadsheet_data_to_text(&data);
                cells.push(((row as usize, column as usize), text));
            }
        }
        Ok(cells)
    } else {
        let range = workbook
            .worksheet_range(name)
            .map_err(|error| error.to_string())?;
        let (start_row, start_column) = range.start().unwrap_or_default();
        range
            .used_cells()
            .map(|(row, column, value)| {
                let row = start_row as usize + row;
                let column = start_column as usize + column;
                let display = if let Some(metadata) = legacy.as_mut() {
                    let cell = format!("{}{}", column_label_zero_based(column), row + 1);
                    metadata.capture(cell, value)?
                } else {
                    spreadsheet_data_to_text(value)
                };
                Ok(((row, column), display))
            })
            .collect()
    }
}

/// Keep source scalar types instead of guessing from display strings. The
/// existing metadata carrier retains these for model creation and replay.
/// Calamine exposes date categories, not the original XLS format code.
fn legacy_xls_scalar(value: &Data) -> Result<(Value, Option<&'static str>), String> {
    let (scalar, format) = match value {
        Data::Int(value) => (Value::from(*value), None),
        Data::Float(value) => (Value::from(*value), None),
        Data::Bool(value) => (Value::from(*value), None),
        Data::DateTime(value) if value.is_duration() => {
            (Value::from(value.as_f64()), Some("[h]:mm:ss"))
        }
        Data::DateTime(value) => {
            let date = value
                .as_datetime()
                .ok_or("XLS date is outside the supported range")?;
            let epoch = chrono::NaiveDate::from_ymd_opt(1899, 12, 30)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap();
            let calendar_serial =
                date.signed_duration_since(epoch).num_milliseconds() as f64 / 86_400_000.0;
            // Calamine carries the 1904 date system in each date cell. Use
            // its calendar conversion to detect that epoch, while retaining
            // the exact source fraction (including Excel's fictitious day 60).
            // Fractions below one are time-of-day values in either epoch.
            let serial = if !(0.0..1.0).contains(&value.as_f64())
                && calendar_serial - value.as_f64() > 1461.0
            {
                value.as_f64() + 1462.0
            } else {
                value.as_f64()
            };
            let format = if (0.0..1.0).contains(&serial) {
                "hh:mm:ss"
            } else if serial.fract() == 0.0 {
                "yyyy-mm-dd"
            } else {
                "yyyy-mm-dd hh:mm:ss"
            };
            (Value::from(serial), Some(format))
        }
        _ => (Value::String(spreadsheet_data_to_text(value)), None),
    };
    Ok((scalar, format))
}

/// Ragged projected rows preserve sparse XML coordinates without expanding
/// a dense rectangle to include exceptional inline strings.
struct SpreadsheetImportRows {
    rows: Vec<Vec<String>>,
    start_row: usize,
    start_column: usize,
    total_rows: usize,
}

fn project_spreadsheet_import_rows(
    cells: &[SpreadsheetImportCell],
    overrides: Option<&BTreeMap<String, String>>,
    row_limit: Option<usize>,
) -> Result<SpreadsheetImportRows, String> {
    let overrides = overrides
        .into_iter()
        .flatten()
        .map(|(cell, value)| {
            let (column, row) = parse_cell_ref(cell)
                .ok_or_else(|| format!("Invalid inline-string cell reference: {cell}"))?;
            if row > XLSX_MAX_ROWS || column > XLSX_MAX_COLUMNS {
                return Err(format!(
                    "Inline-string cell is outside XLSX worksheet bounds: {cell}"
                ));
            }
            Ok(((row - 1, column - 1), value))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let extent = cells
        .iter()
        .map(|(position, _)| *position)
        .chain(overrides.iter().map(|(position, _)| *position))
        .fold(None, |extent, position| {
            Some(match extent {
                Some(((row, column), end_row)) => (
                    (position.0.min(row), position.1.min(column)),
                    position.0.max(end_row),
                ),
                None => (position, position.0),
            })
        });
    let Some(((start_row, start_column), end_row)) = extent else {
        return Ok(SpreadsheetImportRows {
            rows: Vec::new(),
            start_row: 0,
            start_column: 0,
            total_rows: 0,
        });
    };
    let total_rows = end_row - start_row + 1;
    // Apply the preview window before allocating. Empty rows have no cell
    // slots; a distant text cell cannot densify the whole rectangle.
    let mut rows = vec![Vec::new(); total_rows.min(row_limit.unwrap_or(total_rows))];
    for ((row, column), value) in cells
        .iter()
        .map(|(position, value)| (*position, value))
        .chain(overrides)
    {
        if let Some(values) = rows.get_mut(row - start_row) {
            let column = column - start_column;
            values.resize(values.len().max(column + 1), String::new());
            values[column] = value.clone();
        }
    }
    // The last populated cell can contain whitespace or explicit empty text.
    // Its position and value came from the reader; neither is padding to trim.
    Ok(SpreadsheetImportRows {
        rows,
        start_row,
        start_column,
        total_rows,
    })
}

fn parse_glasswork_sources_sheet(rows: &[Vec<String>]) -> Vec<ImportedSpreadsheetSource> {
    let mut rows = rows.iter();
    let Some(header_row) = rows.next() else {
        return Vec::new();
    };
    let headers = header_row
        .iter()
        .enumerate()
        .map(|(index, cell)| (cell.to_ascii_lowercase(), index))
        .collect::<BTreeMap<_, _>>();
    rows.filter_map(|row| {
        let get = |header: &str| {
            headers
                .get(&header.to_ascii_lowercase())
                .and_then(|index| row.get(*index))
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        };
        let source_id = get("Source ID");
        let title = get("Title")
            .or_else(|| source_id.clone())
            .unwrap_or_else(|| "Imported source".to_string());
        if source_id.is_none()
            && title == "Imported source"
            && get("URI").is_none()
            && get("Excerpt").is_none()
        {
            return None;
        }
        Some(ImportedSpreadsheetSource {
            source_id,
            title,
            uri: get("URI"),
            source_type: get("Type"),
            excerpt: get("Excerpt"),
            retrieved_at: get("Retrieved At"),
        })
    })
    .collect()
}

fn parse_glasswork_metadata_sheet(rows: &[Vec<String>]) -> BTreeMap<String, String> {
    let allowed = [
        "modelId",
        "snapshotId",
        "duckdbPath",
        "exportedAt",
        "sheetCount",
    ];
    rows.iter()
        .filter_map(|row| {
            let key = row
                .first()
                .map(|value| value.trim().to_string())
                .filter(|value| allowed.contains(&value.as_str()))?;
            let value = row
                .get(1)
                .map(String::as_str)
                .unwrap_or_default()
                .trim()
                .to_string();
            Some((key, value))
        })
        .collect()
}

fn is_glasswork_sources_sheet(name: &str) -> bool {
    name.trim().eq_ignore_ascii_case("GlassWork Sources")
}

fn is_glasswork_metadata_sheet(name: &str) -> bool {
    name.trim().eq_ignore_ascii_case("GlassWork Model Metadata")
}

fn parse_spreadsheet_text(text: &str) -> ImportedSpreadsheetModel {
    let mut sheets = Vec::new();
    let mut name = "Sheet1".to_string();
    let mut rows = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("[sheet ") && trimmed.ends_with(']') {
            push_text_sheet(&mut sheets, &name, std::mem::take(&mut rows));
            name = trimmed
                .trim_start_matches("[sheet ")
                .trim_end_matches(']')
                .to_string();
        } else if !trimmed.is_empty() {
            rows.push(
                trimmed
                    .split('|')
                    .map(|cell| cell.trim().to_string())
                    .collect(),
            );
        }
    }
    push_text_sheet(&mut sheets, &name, rows);
    ImportedSpreadsheetModel {
        model_id: None,
        snapshot_id: None,
        duckdb_path: None,
        provenance_metadata: BTreeMap::new(),
        provenance_sources: Vec::new(),
        named_ranges: Vec::new(),
        sheets,
        truncated: false,
    }
}

fn push_text_sheet(sheets: &mut Vec<ImportedSpreadsheetSheet>, name: &str, rows: Vec<Vec<String>>) {
    if rows.is_empty() {
        return;
    }
    sheets.push(ImportedSpreadsheetSheet {
        name: name.to_string(),
        rows,
        formulas: BTreeMap::new(),
        number_formats: BTreeMap::new(),
        cell_styles: BTreeMap::new(),
        start_row: Some(1),
        start_column: Some(1),
        frozen_rows: 0,
        frozen_columns: 0,
    });
}

pub(crate) fn parse_delimited_spreadsheet_import_model(
    input: impl std::io::Read,
    delimiter: u8,
    row_limit: Option<usize>,
) -> Option<ImportedSpreadsheetModel> {
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .has_headers(false)
        .flexible(true)
        .from_reader(input);
    let mut truncated = false;
    let mut rows = Vec::new();
    let mut number_formats = BTreeMap::new();
    for (row_index, record) in reader.records().enumerate() {
        if row_limit == Some(row_index) {
            truncated = true;
            break;
        }
        let record = record.ok()?;
        rows.push(
            record
                .iter()
                .enumerate()
                .map(|(column_index, value)| {
                    if let Some(format) = delimited_decimal_number_format(value) {
                        let cell =
                            format!("{}{}", column_label_zero_based(column_index), row_index + 1);
                        number_formats.insert(cell, format);
                    }
                    value.to_string()
                })
                .collect(),
        );
    }
    Some(ImportedSpreadsheetModel {
        model_id: None,
        snapshot_id: None,
        duckdb_path: None,
        provenance_metadata: BTreeMap::new(),
        provenance_sources: Vec::new(),
        named_ranges: Vec::new(),
        sheets: vec![ImportedSpreadsheetSheet {
            name: "Sheet1".to_string(),
            rows,
            formulas: BTreeMap::new(),
            number_formats,
            cell_styles: BTreeMap::new(),
            start_row: Some(1),
            start_column: Some(1),
            frozen_rows: 0,
            frozen_columns: 0,
        }],
        truncated,
    })
}

fn delimited_decimal_number_format(value: &str) -> Option<String> {
    if value.trim() != value {
        return None;
    }
    let unsigned = value
        .strip_prefix('-')
        .or_else(|| value.strip_prefix('+'))
        .unwrap_or(value);
    let (integer, fraction) = unsigned.split_once('.')?;
    if integer.is_empty()
        || !integer.bytes().all(|byte| byte.is_ascii_digit())
        || fraction.is_empty()
        || fraction.len() > 30
        || !fraction.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    Some(format!("0.{}", "0".repeat(fraction.len())))
}

fn spreadsheet_formula_map(range: &calamine::Range<String>) -> BTreeMap<String, String> {
    let (start_row, start_column) = range.start().unwrap_or((0, 0));
    range
        .used_cells()
        .filter_map(|(row, column, formula)| {
            let formula = formula.trim();
            if formula.is_empty() {
                return None;
            }
            let cell = format!(
                "{}{}",
                column_label_zero_based(start_column as usize + column),
                start_row as usize + row + 1
            );
            Some((
                cell,
                if formula.starts_with('=') {
                    formula.to_string()
                } else {
                    format!("={formula}")
                },
            ))
        })
        .collect()
}

fn spreadsheet_data_to_text(value: &Data) -> String {
    match value {
        Data::Empty => String::new(),
        Data::String(value) => value.clone(),
        Data::Float(value) => value.to_string(),
        Data::Int(value) => value.to_string(),
        Data::Bool(value) => if *value { "TRUE" } else { "FALSE" }.to_string(),
        Data::DateTime(value) => value.to_string(),
        Data::DateTimeIso(value) | Data::DurationIso(value) => value.clone(),
        Data::Error(value) => value.to_string(),
    }
}

fn parse_document_import_model(text: &str, format: &str) -> ImportedDocumentModel {
    let paragraphs = preview_paragraphs(text).map(ToOwned::to_owned).collect();
    let page_count = (format == "pdf").then(|| text.matches("[page ").count().max(1));
    ImportedDocumentModel {
        paragraphs,
        page_count,
    }
}

fn parse_slides_import_model(text: &str) -> ImportedSlidesModel {
    let mut slides = Vec::new();
    let mut number = 1;
    let mut lines = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("[slide ") && trimmed.ends_with(']') {
            push_slide(&mut slides, number, &lines);
            lines.clear();
            number = trimmed
                .trim_start_matches("[slide ")
                .trim_end_matches(']')
                .parse()
                .unwrap_or(slides.len() + 1);
        } else if !trimmed.is_empty() {
            lines.push(trimmed.to_string());
        }
    }
    push_slide(&mut slides, number, &lines);
    ImportedSlidesModel { slides }
}

fn push_slide(slides: &mut Vec<ImportedSlideModel>, number: usize, lines: &[String]) {
    if lines.is_empty() {
        return;
    }
    slides.push(ImportedSlideModel {
        number,
        title: lines
            .first()
            .cloned()
            .unwrap_or_else(|| format!("Slide {number}")),
        body: lines.iter().skip(1).cloned().collect::<Vec<_>>().join("\n"),
    });
}

fn import_summary(kind: &str, format: &str, text: &str) -> String {
    let count = text.lines().filter(|line| !line.trim().is_empty()).count();
    match kind {
        "spreadsheet" => format!("Imported {format} workbook model with {count} readable rows."),
        "word" => format!("Imported {format} document model with {count} readable text blocks."),
        "slides" => {
            format!("Imported {format} presentation model with {count} readable text blocks.")
        }
        _ => format!("Imported {format} document with {count} readable text blocks."),
    }
}

pub(crate) fn format_from_path(path: &str) -> String {
    Path::new(path)
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("document")
        .to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glass_slides::SlidesDocument;

    #[test]
    fn unclear_date_columns_are_named_in_the_import_message() {
        use crate::sheet_core::ops::SpreadsheetImportWarning;
        let notice = |columns: &[&str]| {
            unclear_dates_notice(&[SpreadsheetImportWarning::UnclearTextDates {
                sheet: "Sales".into(),
                columns: columns.iter().map(ToString::to_string).collect(),
            }])
            .unwrap()
        };
        assert!(notice(&["B"]).starts_with("The dates in column B are still text"));
        assert!(notice(&["A", "B", "D"]).contains("columns A, B and D are still text"));
        assert_eq!(unclear_dates_notice(&[]), None);
    }

    #[test]
    fn xlsb_compatibility_import_refuses_loss_and_preserves_ordinary_formulas() {
        use crate::spreadsheet::{xlsb_fixture, FormulaKind};
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("Control.xlsb");
        for kind in [
            FormulaKind::Shared,
            FormulaKind::SparseShared,
            FormulaKind::Ordinary,
        ] {
            std::fs::write(&source, xlsb_fixture(kind)).unwrap();
            let imported = parse_spreadsheet_workbook_model(source.to_str().unwrap()).unwrap();
            assert_eq!(imported.sheets[0].formulas["B1"], "=A1+1");
            assert_eq!(imported.sheets[0].formulas["B2"], "=A2+1");
        }
        for kind in [
            FormulaKind::Array,
            FormulaKind::Missing,
            FormulaKind::WrongRow,
            FormulaKind::WrongColumn,
            FormulaKind::MissingExtra,
            FormulaKind::Empty,
            FormulaKind::Mixed,
            FormulaKind::Unreadable,
            FormulaKind::InvalidRow,
        ] {
            let source_bytes = xlsb_fixture(kind);
            std::fs::write(&source, &source_bytes).unwrap();
            let error = match parse_spreadsheet_workbook_model(source.to_str().unwrap()) {
                Ok(_) => panic!("lossy XLSB must refuse"),
                Err(error) => error,
            };
            assert!(error.contains("Save the workbook as XLSX"), "{error}");
            assert_eq!(std::fs::read(&source).unwrap(), source_bytes);
        }
    }

    #[test]
    fn legacy_xls_cached_error_and_text_kinds_survive_unsupported_formula_export() {
        use crate::storage::spreadsheet_model::{
            self, SpreadsheetModelCreateInput, SpreadsheetModelSheetInput,
        };
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let directory = tempfile::tempdir().unwrap();
        let source =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/spreadsheet/legacy-types.xls");
        let mut imported = parse_spreadsheet_workbook_model(source.to_str().unwrap()).unwrap();
        // Keep the real BIFF cached scalar kinds, but make the two formulas
        // unevaluable so export must use those retained caches unchanged.
        imported.sheets[0]
            .formulas
            .insert("C4".into(), "=NOPE(1)".into());
        imported.sheets[0]
            .formulas
            .insert("B2".into(), "=NOPE(2)".into());
        let created = spreadsheet_model::create_model(
            &directory.path().join("models"),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Retained XLS caches".into(),
                source_path: None,
                format: "xls".into(),
                sheets: imported
                    .sheets
                    .into_iter()
                    .map(|sheet| SpreadsheetModelSheetInput {
                        name: sheet.name,
                        rows: sheet.rows,
                        formulas: sheet.formulas,
                        number_formats: sheet.number_formats,
                        start_row: sheet.start_row,
                        start_column: sheet.start_column,
                    })
                    .collect(),
                sources: Vec::new(),
                imported_metadata: imported.provenance_metadata,
            },
        )
        .unwrap();
        crate::spreadsheet::warm_session(&created.model_id).unwrap();
        let output = directory.path().join("retained-caches.xlsx");
        crate::spreadsheet::export_model_xlsx(&created.model_id, None, &output, false).unwrap();
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&output).unwrap()).unwrap();
        let mut xml = String::new();
        std::io::Read::read_to_string(
            &mut archive.by_name("xl/worksheets/sheet1.xml").unwrap(),
            &mut xml,
        )
        .unwrap();
        for (reference, kind, cached) in [("B2", "str", "2.0"), ("C4", "e", "#DIV/0!")] {
            let prefix = format!("<c r=\"{reference}\"");
            let cell = xml
                .split(&prefix)
                .nth(1)
                .unwrap()
                .split("</c>")
                .next()
                .unwrap();
            assert!(
                cell.contains(&format!(" t=\"{kind}\"")),
                "{reference}: {cell}"
            );
            assert!(
                cell.contains(&format!("<v>{cached}</v>")),
                "{reference}: {cell}"
            );
        }
        spreadsheet_model::delete_model(&created.model_id).unwrap();
    }

    #[test]
    fn legacy_xls_error_constants_and_literal_error_text_remain_distinct() {
        let mut metadata = LegacyXlsCellMetadata::default();
        metadata
            .capture("A1".into(), &Data::Error(calamine::CellErrorType::Div0))
            .unwrap();
        metadata
            .capture("A2".into(), &Data::String("#DIV/0!".into()))
            .unwrap();
        assert_eq!(metadata.error_literals["A1"], "=#DIV/0!");
        assert!(!metadata.error_literals.contains_key("A2"));
        assert_eq!(metadata.values["A2"], Value::String("#DIV/0!".into()));
    }

    #[test]
    fn legacy_xls_comparison_tokens_survive_conversion_at_equality_boundary() {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("Comparisons.xls");
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("fixtures/spreadsheet/legacy-comparisons.xls"),
            &source,
        )
        .unwrap();
        let mut workbook = crate::spreadsheet::open_calamine_workbook(&source).unwrap();
        let source_formulas = workbook.worksheet_formula("Comparisons").unwrap();
        for (index, threshold) in ["0", "0*1", "SUM(0,0)"].into_iter().enumerate() {
            let row = index as u32 + 1;
            assert_eq!(
                source_formulas.get_value((row, 1)),
                Some(&format!("A{}>{threshold}", row + 1))
            );
            assert_eq!(
                source_formulas.get_value((row, 2)),
                Some(&format!("A{}>={threshold}", row + 1))
            );
        }
        let converted = convert_legacy_xls_to_xlsx(
            &directory.path().join("models"),
            &source,
            &SpreadsheetOperationContext::default(),
            |_| Ok(()),
        )
        .unwrap();
        let mut workbook = crate::spreadsheet::open_calamine_workbook(&converted.path).unwrap();
        let formulas = workbook.worksheet_formula("Comparisons").unwrap();
        let cells = workbook.worksheet_range("Comparisons").unwrap();
        for (row, greater, at_least) in [(1, false, false), (2, false, true), (3, true, true)] {
            assert_eq!(
                formulas.get_value((row, 1)),
                source_formulas.get_value((row, 1))
            );
            assert_eq!(
                formulas.get_value((row, 2)),
                source_formulas.get_value((row, 2))
            );
            assert_eq!(cells.get_value((row, 1)), Some(&Data::Bool(greater)));
            assert_eq!(cells.get_value((row, 2)), Some(&Data::Bool(at_least)));
        }
    }

    #[test]
    fn legacy_xls_shared_formulas_survive_conversion() {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("Shared.xls");
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("fixtures/spreadsheet/legacy-shared-formulas.xls"),
            &source,
        )
        .unwrap();
        let converted = convert_legacy_xls_to_xlsx(
            &directory.path().join("models"),
            &source,
            &SpreadsheetOperationContext::default(),
            |_| Ok(()),
        )
        .unwrap();
        for path in [&source, &converted.path] {
            let mut workbook = crate::spreadsheet::open_calamine_workbook(path).unwrap();
            let formulas = workbook.worksheet_formula("Comparisons").unwrap();
            for row in 1..=3u32 {
                let cell = row + 1;
                assert_eq!(
                    formulas.get_value((row, 1)),
                    Some(&format!("A{cell}>0")),
                    "{path:?}"
                );
                assert_eq!(
                    formulas.get_value((row, 2)),
                    Some(&format!("A{cell}>=0")),
                    "{path:?}"
                );
            }
        }
    }

    /// An array formula would become an ordinary one, and a shared formula
    /// whose definition is missing would become its cached value.
    #[test]
    fn legacy_xls_array_and_unresolved_shared_formulas_refuse_conversion() {
        let fixture = std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("fixtures/spreadsheet/legacy-shared-formulas.xls"),
        )
        .unwrap();
        // The ShrFmla record of B2:B4: type, a 19-byte length, then its body.
        let shared = [0xBC, 0x04, 0x13, 0x00, 0x01, 0x00, 0x03, 0x00, 0x01, 0x01];
        let at = fixture
            .windows(shared.len())
            .position(|bytes| bytes == shared)
            .unwrap();
        // The same range as an Array record holding the formula `5`.
        let mut array = fixture.clone();
        array[at..at + 2].copy_from_slice(&[0x21, 0x02]);
        array[at + 10..at + 23]
            .copy_from_slice(&[0, 0, 0, 0, 0, 0, 0x03, 0x00, 0x1E, 0x05, 0x00, 0, 0]);
        // A record type no reader knows, so the definition is missing.
        let mut missing = fixture;
        missing[at..at + 2].copy_from_slice(&[0xFF, 0x7F]);

        for (bytes, reason) in [(array, "array formula"), (missing, "missing array/shared")] {
            let directory = tempfile::tempdir().unwrap();
            let source = directory.path().join("Shared.xls");
            std::fs::write(&source, &bytes).unwrap();
            let mut workbook = crate::spreadsheet::open_calamine_workbook(&source).unwrap();
            let formulas = workbook.worksheet_formula("Comparisons").unwrap();
            let formula = formulas.get_value((1, 1)).unwrap();
            assert!(formula.contains(reason), "{formula}");
            let error = convert_legacy_xls_to_xlsx(
                &directory.path().join("models"),
                &source,
                &SpreadsheetOperationContext::default(),
                |_| panic!("unsupported formulas must fail before publication"),
            )
            .unwrap_err();
            assert!(error.contains("Could not read the XLS formula"), "{error}");
            assert!(
                error.contains("Save the workbook as XLSX in Excel or LibreOffice"),
                "{error}"
            );
            assert!(!directory.path().join("Shared_v02.xlsx").exists());
            assert_eq!(std::fs::read(&source).unwrap(), bytes);
        }
    }

    #[test]
    fn legacy_xls_conversion_publishes_new_xlsx_and_reimports_its_package() {
        use crate::storage::spreadsheet_model;
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("Budget.xls");
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/spreadsheet/legacy-types.xls"),
            &source,
        )
        .unwrap();
        let original = std::fs::read(&source).unwrap();
        let occupied = directory.path().join("Budget_v02.xlsx");
        std::fs::write(&occupied, b"existing workbook").unwrap();
        let model_root = directory.path().join("models");
        let operation = SpreadsheetOperationContext::default();
        let mut validated = Vec::new();
        let conversion =
            convert_legacy_xls_to_xlsx(&model_root, &source, &operation, |candidate| {
                assert!(
                    spreadsheet_model::find_reusable_model(
                        source.to_str().unwrap(),
                        &spreadsheet_model::source_file_hash(&source).unwrap(),
                    )
                    .unwrap()
                    .is_none(),
                    "temporary conversion model must not be reusable by concurrent imports"
                );
                validated.push(candidate.to_path_buf());
                Ok(())
            })
            .unwrap();
        assert!(
            conversion.message.is_empty(),
            "ordinary conversion must not expose exporter internals: {}",
            conversion.message
        );
        let converted = conversion.path;
        assert_eq!(converted, directory.path().join("Budget_v03.xlsx"));
        assert!(validated.contains(&converted));
        assert_eq!(std::fs::read(&source).unwrap(), original);
        assert_eq!(std::fs::read(&occupied).unwrap(), b"existing workbook");

        let created = crate::spreadsheet::import_spreadsheet_file_streaming(
            crate::spreadsheet::SpreadsheetFileImportRequest {
                model_root: &model_root,
                path: &converted,
                project_id: None,
                session_id: None,
                title: "Budget_v03.xlsx".into(),
            },
            &operation,
        )
        .unwrap()
        .unwrap();
        let record = spreadsheet_model::get_model_record(&created.model_id).unwrap();
        assert_eq!(record.source_path.as_deref(), converted.to_str());
        assert!(spreadsheet_model::model_source_package(&created.model_id)
            .unwrap()
            .is_some());
        let mut workbook = crate::spreadsheet::open_calamine_workbook(&converted).unwrap();
        let cells = workbook.worksheet_range("Typed cells").unwrap();
        assert_eq!(cells.get_value((1, 0)), Some(&Data::String("00123".into())));
        assert_eq!(cells.get_value((2, 1)), Some(&Data::Float(12.5)));
        assert_eq!(
            workbook.sheets_metadata()[1].visible,
            calamine::SheetVisible::Hidden
        );

        let error = convert_legacy_xls_to_xlsx(&model_root, &source, &operation, |_| {
            assert!(
                std::fs::read_dir(directory.path()).unwrap().all(|entry| {
                    !entry
                        .unwrap()
                        .file_name()
                        .to_string_lossy()
                        .starts_with(".glasswork-")
                }),
                "a denied destination must not receive an export staging file"
            );
            Err("publication refused".into())
        })
        .unwrap_err();
        assert!(error.contains("publication refused"));
        assert!(!directory.path().join("Budget_v04.xlsx").exists());
        let cancelled = SpreadsheetCancellationToken::default();
        cancelled.cancel();
        let operation =
            SpreadsheetOperationContext::new(cancelled, SpreadsheetOperationLimits::default());
        assert!(convert_legacy_xls_to_xlsx(&model_root, &source, &operation, |_| Ok(())).is_err());
        assert!(!directory.path().join("Budget_v04.xlsx").exists());
        assert_eq!(std::fs::read(&source).unwrap(), original);

        crate::spreadsheet::apply_operations(
            &created.model_id,
            "user",
            vec![
                crate::spreadsheet::ops::SpreadsheetModelOperation::SetCell {
                    sheet: "Typed cells".into(),
                    cell: "L2".into(),
                    value: None,
                    formula: Some("=NOPE((".into()),
                },
            ],
        )
        .unwrap();
        let conversion = export_legacy_xls_model(
            &created.model_id,
            &source,
            &SpreadsheetOperationContext::default(),
            |_| Ok(()),
        )
        .unwrap();
        assert!(
            conversion.message.contains("Calculation limitation:"),
            "{}",
            conversion.message
        );
        assert!(
            conversion.message.contains("may be stale"),
            "{}",
            conversion.message
        );
        spreadsheet_model::delete_model(&created.model_id).unwrap();
    }

    #[test]
    fn legacy_xls_preserves_types_dates_formulas_and_originals_through_xlsx_export() {
        use crate::storage::spreadsheet_model::{
            self, SpreadsheetModelCreateInput, SpreadsheetModelSheetInput,
        };
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let directory = tempfile::tempdir().unwrap();
        for fixture in ["legacy-types.xls", "legacy-1904.xls"] {
            let source = directory.path().join(fixture);
            std::fs::copy(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("fixtures/spreadsheet")
                    .join(fixture),
                &source,
            )
            .unwrap();
            let original = std::fs::read(&source).unwrap();
            assert_eq!(
                &original[..8],
                &[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1]
            );
            let mut source_reader = crate::spreadsheet::open_calamine_workbook(&source).unwrap();
            assert_eq!(
                source_reader
                    .worksheet_formula("Typed cells")
                    .unwrap()
                    .get_value((3, 3))
                    .map(String::as_str),
                Some("C3>0"),
                "BIFF greater-than must not become greater-than-or-equal"
            );
            assert_eq!(
                source_reader
                    .worksheet_formula("Typed cells")
                    .unwrap()
                    .get_value((3, 2))
                    .map(String::as_str),
                Some("#N/A"),
                "LibreOffice emitted a source formula with a stale error cache"
            );
            let imported = parse_spreadsheet_workbook_model(source.to_str().unwrap()).unwrap();
            assert_eq!(imported.sheets.len(), 2);
            let values: Value = serde_json::from_str(
                &imported.provenance_metadata[spreadsheet_model::FORMULA_CACHE_VALUES_METADATA_KEY],
            )
            .unwrap();
            let typed = &values["Typed cells"];
            let kinds: Value = serde_json::from_str(
                &imported.provenance_metadata[spreadsheet_model::CELL_VALUE_TYPES_METADATA_KEY],
            )
            .unwrap();
            for (cell, expected) in [
                ("C4", "e"),
                ("B2", "s"),
                ("G2", "s"),
                ("C2", "n"),
                ("D2", "b"),
            ] {
                assert_eq!(
                    kinds["Typed cells"][cell].as_str(),
                    Some(expected),
                    "{fixture} {cell}"
                );
            }
            for (cell, expected) in [
                ("A2", "00123"),
                ("B2", "2.0"),
                ("G2", "#VALUE!"),
                ("H2", "2023"),
                ("I2", " "),
                ("J2", "2026-10-02"),
                ("K2", "TRUE"),
            ] {
                assert_eq!(typed[cell].as_str(), Some(expected), "{fixture} {cell}");
            }
            assert_eq!(typed["D2"].as_bool(), Some(true));
            assert_eq!(typed["D3"].as_bool(), Some(false));
            assert_eq!(typed["D4"].as_bool(), Some(true));
            assert_eq!(
                typed["F3"].as_f64(),
                Some(0.5),
                "time of day must not change with the epoch"
            );
            assert_eq!(imported.sheets[0].formulas["C4"], "=#N/A");
            assert_eq!(imported.sheets[0].formulas["D4"], "=C3>0");
            assert_eq!(typed["C2"].as_f64(), Some(1250.5));
            assert_eq!(typed["B3"].as_f64(), Some(12.5));
            assert_eq!(
                typed["E2"].as_f64(),
                Some(46298.0),
                "1904 dates must be normalized"
            );
            assert!((typed["E3"].as_f64().unwrap() - 46298.520833333336).abs() < 1e-9);
            assert_eq!(imported.sheets[0].number_formats["E2"], "yyyy-mm-dd");
            assert_eq!(imported.sheets[0].number_formats["E4"], "yyyy-mm-dd");
            assert_eq!(imported.sheets[0].formulas["E4"], "=E2+1");
            assert_eq!(typed["E4"].as_f64(), Some(46299.0));
            assert_eq!(imported.sheets[0].number_formats["F2"], "[h]:mm:ss");
            assert_eq!(imported.sheets[0].formulas["B2"], "=TEXT(2,\"0.0\")");
            assert!(imported.sheets[0].formulas["B3"].contains("Lookup!A2"));
            assert_eq!(
                spreadsheet_model::import_warnings_from_metadata(&imported.provenance_metadata),
                vec![crate::spreadsheet::ops::SpreadsheetImportWarning::LegacyXls {}]
            );
            let created = spreadsheet_model::create_model(
                &directory.path().join("models"),
                SpreadsheetModelCreateInput {
                    project_id: None,
                    session_id: None,
                    title: fixture.into(),
                    source_path: Some(source.to_string_lossy().into_owned()),
                    format: "xls".into(),
                    sheets: imported
                        .sheets
                        .into_iter()
                        .map(|sheet| SpreadsheetModelSheetInput {
                            name: sheet.name,
                            rows: sheet.rows,
                            formulas: sheet.formulas,
                            number_formats: sheet.number_formats,
                            start_row: sheet.start_row,
                            start_column: sheet.start_column,
                        })
                        .collect(),
                    sources: Vec::new(),
                    imported_metadata: imported.provenance_metadata,
                },
            )
            .unwrap();
            assert_eq!(typed["C4"].as_str(), Some("#DIV/0!"));
            let stored_kinds = spreadsheet_model::query_model(
                &created.model_id,
                "SELECT cell_ref, value_type FROM cells WHERE sheet_name = 'Typed cells' AND cell_ref IN ('B2', 'C4', 'G2') ORDER BY cell_ref",
                3,
            ).unwrap();
            assert_eq!(
                stored_kinds.rows,
                vec![
                    vec![serde_json::json!("B2"), serde_json::json!("s")],
                    vec![serde_json::json!("C4"), serde_json::json!("e")],
                    vec![serde_json::json!("G2"), serde_json::json!("s")],
                ]
            );
            crate::spreadsheet::warm_session(&created.model_id).unwrap();
            let refused =
                crate::spreadsheet::export_model_xlsx(&created.model_id, None, &source, true)
                    .unwrap_err();
            assert!(refused.contains("new .xlsx path"), "{refused}");
            let target = source.with_extension("xlsx");
            crate::spreadsheet::export_model_xlsx(&created.model_id, None, &target, false).unwrap();
            assert_eq!(std::fs::read(&source).unwrap(), original);
            let mut reopened = crate::spreadsheet::open_calamine_workbook(&target).unwrap();
            assert_eq!(
                reopened.sheets_metadata()[1].visible,
                calamine::SheetVisible::Hidden
            );
            let cells = reopened.worksheet_range("Typed cells").unwrap();
            for (position, expected) in [
                ((1, 0), "00123"),
                ((1, 6), "#VALUE!"),
                ((1, 7), "2023"),
                ((1, 8), " "),
                ((1, 9), "2026-10-02"),
                ((1, 10), "TRUE"),
            ] {
                assert_eq!(
                    cells.get_value(position),
                    Some(&Data::String(expected.into())),
                    "{fixture} {position:?}"
                );
            }
            assert_eq!(cells.get_value((1, 3)), Some(&Data::Bool(true)));
            assert_eq!(cells.get_value((2, 3)), Some(&Data::Bool(false)));
            assert_eq!(cells.get_value((3, 3)), Some(&Data::Bool(true)));
            assert_eq!(
                cells.get_value((4, 3)),
                Some(&Data::Bool(true)),
                "source error formula must satisfy ISERROR after recalculation"
            );
            assert_eq!(
                cells.get_value((5, 3)),
                Some(&Data::Bool(false)),
                "literal error-looking text stays text"
            );
            assert_eq!(
                cells.get_value((3, 2)),
                Some(&Data::Error(calamine::CellErrorType::NA))
            );
            let Some(Data::DateTime(formula_date)) = cells.get_value((3, 4)) else {
                panic!("recalculated date formula lost its date type: {fixture}")
            };
            assert!(formula_date.is_datetime());
            assert_eq!(formula_date.as_f64(), 46299.0);
            assert_eq!(
                formula_date.as_datetime(),
                chrono::NaiveDate::from_ymd_opt(2026, 10, 4)
                    .and_then(|date| date.and_hms_opt(0, 0, 0)),
                "date formulas must use the normalized epoch: {fixture}"
            );
            let mut archive = zip::ZipArchive::new(std::fs::File::open(&target).unwrap()).unwrap();
            let xml = crate::ooxml::zip_text(&mut archive, "xl/worksheets/sheet1.xml").unwrap();
            let formula_cell = xml
                .split("<c r=\"E4\"")
                .nth(1)
                .unwrap()
                .split("</c>")
                .next()
                .unwrap();
            assert!(
                formula_cell.contains("<f>E2+1</f>") && formula_cell.contains("<v>46299</v>"),
                "date formula and normalized numeric cache must survive: {formula_cell}"
            );
            let exported_metadata =
                crate::spreadsheet::read_xlsx_import_metadata_with_progress(&target, |_, _, _| {
                    Ok(())
                })
                .unwrap();
            assert_eq!(
                exported_metadata.number_format_maps["Typed cells"]["E4"], "yyyy-mm-dd",
                "exported OOXML must retain the date formula's number format"
            );
            assert_eq!(
                reopened
                    .worksheet_formula("Typed cells")
                    .unwrap()
                    .get_value((3, 4))
                    .map(String::as_str),
                Some("E2+1")
            );
            let text_formula = xml
                .split("<c r=\"B2\"")
                .nth(1)
                .unwrap()
                .split("</c>")
                .next()
                .unwrap();
            assert!(
                text_formula.contains("t=\"str\"") && text_formula.contains("<v>2.0</v>"),
                "numeric-looking formula result must remain text: {text_formula}"
            );
            let Data::DateTime(date) = cells.get_value((1, 4)).unwrap() else {
                panic!("date lost its type")
            };
            assert_eq!(date.as_f64(), 46298.0);
            assert_eq!(
                reopened
                    .worksheet_formula("Typed cells")
                    .unwrap()
                    .get_value((1, 1))
                    .map(String::as_str),
                Some("TEXT(2,\"0.0\")")
            );
            crate::spreadsheet::apply_operations(
                &created.model_id,
                "user",
                vec![
                    crate::spreadsheet::ops::SpreadsheetModelOperation::SetCell {
                        sheet: "Typed cells".into(),
                        cell: "C3".into(),
                        value: Some(Value::from(0)),
                        formula: None,
                    },
                ],
            )
            .unwrap();
            let zero_target = directory.path().join(format!("{fixture}-zero.xlsx"));
            crate::spreadsheet::export_model_xlsx(&created.model_id, None, &zero_target, false)
                .unwrap();
            let mut zero = crate::spreadsheet::open_calamine_workbook(&zero_target).unwrap();
            assert_eq!(
                zero.worksheet_range("Typed cells")
                    .unwrap()
                    .get_value((3, 3)),
                Some(&Data::Bool(false)),
                "C3>0 must be false at C3=0"
            );
        }
    }

    fn pdf_import_request(directory: &Path, fixture: &str) -> ArtifactModeImportRequest {
        let path = directory.join(fixture);
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("fixtures/pdf/generated")
                .join(fixture),
            &path,
        )
        .unwrap();
        ArtifactModeImportRequest {
            kind: "word".into(),
            path: path.to_string_lossy().into_owned(),
            model_id: None,
            import_id: None,
        }
    }

    #[tokio::test]
    async fn pdf_reader_import_accepts_image_only_pages_without_ocr_and_keeps_selectable_text() {
        let directory = tempfile::tempdir().unwrap();
        let image_only = import_pdf(pdf_import_request(directory.path(), "image-only.pdf"))
            .await
            .unwrap();
        assert_eq!(image_only.format, "pdf");
        assert_eq!(image_only.document.as_ref().unwrap().page_count, Some(1));
        assert!(image_only.document.unwrap().paragraphs.is_empty());
        assert!(image_only.text_preview.is_empty());
        assert!(image_only.summary.contains("No selectable text"));
        let text_pdf = import_pdf(pdf_import_request(directory.path(), "tagged.pdf"))
            .await
            .unwrap();
        assert!(!text_pdf.text_preview.trim().is_empty());
        assert!(!text_pdf.document.unwrap().paragraphs.is_empty());
    }

    /// The response keeps 1,800 characters and 80 lines, so the import reads
    /// the leading pages that hold them: on every corpus file it builds the
    /// preview and paragraphs the whole text builds, and on the 120-page
    /// file it stops early.
    #[test]
    fn pdf_import_preview_reads_the_leading_pages_and_keeps_what_the_whole_text_keeps() {
        let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/pdf/generated");
        let mut compared = 0;
        for entry in std::fs::read_dir(&corpus).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().and_then(|value| value.to_str()) != Some("pdf") {
                continue;
            }
            let Ok(document) = crate::glass_pdf::open_file(&path) else {
                continue;
            };
            let (Ok(whole), Ok(preview)) = (document.plain_text(), pdf_preview_text(&document))
            else {
                continue;
            };
            assert!(whole.starts_with(&preview), "{}", path.display());
            assert_eq!(
                preview
                    .chars()
                    .take(IMPORT_PREVIEW_CHARS)
                    .collect::<String>(),
                whole.chars().take(IMPORT_PREVIEW_CHARS).collect::<String>(),
                "{}",
                path.display()
            );
            assert_eq!(
                preview_paragraphs(&preview).collect::<Vec<_>>(),
                preview_paragraphs(&whole).collect::<Vec<_>>(),
                "{}",
                path.display()
            );
            assert_eq!(preview.trim().is_empty(), whole.trim().is_empty());
            if path.file_name().and_then(|value| value.to_str()) == Some("long.pdf") {
                assert!(preview.len() < whole.len(), "long.pdf was read whole");
            }
            compared += 1;
        }
        assert!(compared > 10, "only {compared} corpus files compared");
    }

    /// The import counts pages without loading them, so a page PDFium
    /// cannot load no longer stops the import: the reader's open, which
    /// loads every page, is the step that reports it, by number.
    #[tokio::test]
    async fn a_pdf_with_a_damaged_later_page_imports_and_the_reader_open_names_the_page() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("damaged-page.pdf");
        let page = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>";
        let bytes = glasspdf_core::testing::assemble_pdf(&[
            "<< /Type /Catalog /Pages 2 0 R >>".into(),
            "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>".into(),
            page.into(),
            "(not a page)".into(),
            page.into(),
        ]);
        std::fs::write(&path, bytes).unwrap();
        let imported = import_pdf(ArtifactModeImportRequest {
            kind: "word".into(),
            path: path.to_string_lossy().into_owned(),
            model_id: None,
            import_id: None,
        })
        .await
        .unwrap();
        assert_eq!(imported.document.unwrap().page_count, Some(3));
        assert!(imported.summary.contains("Text preview unavailable"));
        let error = crate::pdf_handles::registry()
            .open(&path, None)
            .expect_err("the reader opened a document with an unloadable page");
        assert!(error.to_string().contains("page 2"), "{error}");
    }

    #[tokio::test]
    async fn pdf_reader_import_leaves_password_entry_to_the_reader() {
        let directory = tempfile::tempdir().unwrap();
        let imported = import_pdf(pdf_import_request(directory.path(), "encrypted-user.pdf"))
            .await
            .unwrap();
        assert_eq!(imported.document.unwrap().page_count, None);
        assert!(imported.text_preview.is_empty());
        assert!(imported.summary.contains("password in the reader"));
    }

    #[tokio::test]
    async fn pdf_reader_import_identifies_an_unavailable_backend() {
        // The backend switch is process-wide. Leave parallel imports undisturbed.
        if std::env::var("GLASSPDF_DISABLE_PDFIUM").as_deref() != Ok("1") {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "artifact_import::tests::pdf_reader_import_identifies_an_unavailable_backend",
                ])
                .env("GLASSPDF_DISABLE_PDFIUM", "1")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "{stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        let directory = tempfile::tempdir().unwrap();
        let error = import_pdf(pdf_import_request(directory.path(), "tagged.pdf"))
            .await
            .unwrap_err();
        assert_eq!(error, "GW-IMPORT-PDF-BACKEND-UNAVAILABLE");
    }

    #[tokio::test]
    async fn pdf_reader_import_still_rejects_malformed_files() {
        let directory = tempfile::tempdir().unwrap();
        let error = import_pdf(pdf_import_request(directory.path(), "malformed.pdf"))
            .await
            .unwrap_err();
        assert!(error.contains("Could not open PDF in Workbench"), "{error}");
    }

    /// Pins which caller pays for which image check: import decodes every
    /// pixel once (a truncated PNG never becomes a session), while
    /// `workbench_image_read` re-serves the file after the header checks
    /// and leaves the pixels to the webview.
    #[tokio::test]
    async fn import_decodes_pixels_and_the_webview_read_checks_the_header() {
        let mut state = 0x9e37_79b9_u32;
        let noisy = image::RgbImage::from_fn(64, 64, |_, _| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let [_, r, g, b] = state.to_le_bytes();
            image::Rgb([r, g, b])
        });
        let mut encoded = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(noisy)
            .write_to(&mut encoded, image::ImageFormat::Png)
            .unwrap();
        let png = encoded.into_inner();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flyer.png");
        std::fs::write(&path, &png[..png.len() * 6 / 10]).unwrap();
        let path = path.to_string_lossy().into_owned();

        let request = ArtifactModeImportRequest {
            kind: "word".into(),
            path: path.clone(),
            model_id: None,
            import_id: None,
        };
        assert!(
            import_image(request).await.is_err(),
            "import must full-decode"
        );
        let served = crate::commands::image_preview::workbench_image_read(
            crate::commands::image_preview::WorkbenchImageReadRequest { path },
        )
        .await;
        assert!(served.is_ok(), "the webview read must stop at the header");
    }

    #[test]
    fn blank_presentation_opens_with_one_slide_titled_after_the_file_stem() {
        let directory = tempfile::tempdir().unwrap();
        let path = blank_destination(
            directory.path().join("Q3 board"),
            BlankDocument::Presentation,
        )
        .unwrap();
        assert_eq!(path, directory.path().join("Q3 board.pptx"));

        let response = create_blank_presentation(&path).unwrap();

        let reopened = SlidesDocument::open(std::fs::read(&path).unwrap()).unwrap();
        let slides = &reopened.descriptor().slides;
        assert_eq!(slides.len(), 1);
        assert_eq!(slides[0].title, "Q3 board");
        // The 16:9 creation template: every box on the slide lies on it.
        let deck = reopened.descriptor();
        assert!(slides[0].shapes.len() >= 2, "{:?}", slides[0].shapes);
        for shape in &slides[0].shapes {
            let rect = shape.rect.as_ref().expect("a created box has geometry");
            assert!(
                rect.x >= 0.0
                    && rect.y >= 0.0
                    && rect.x + rect.width <= deck.width
                    && rect.y + rect.height <= deck.height,
                "{} lies off the {}x{} slide: {rect:?}",
                shape.name,
                deck.width,
                deck.height
            );
        }
        assert_eq!(response.kind, "slides");
        assert_eq!(response.format, "pptx");
        assert_eq!(response.title, "Q3 board.pptx");
        let model = response
            .slides
            .expect("a created deck carries a slides model");
        assert_eq!(model.slides.len(), 1);
        assert_eq!(model.slides[0].number, 1);
        assert_eq!(model.slides[0].title, "Q3 board");
        assert_eq!(model.slides[0].body, "");
    }

    #[test]
    fn blank_presentation_with_a_blank_stem_takes_the_default_title() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("  .pptx");

        create_blank_presentation(&path).unwrap();

        let reopened = SlidesDocument::open(std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            reopened.descriptor().slides[0].title,
            "Untitled presentation"
        );
    }

    #[test]
    fn blank_documents_refuse_an_existing_path_or_another_file_type() {
        let directory = tempfile::tempdir().unwrap();
        let existing = directory.path().join("deck.pptx");
        std::fs::write(&existing, b"keep me").unwrap();

        let refused = blank_destination(existing.clone(), BlankDocument::Presentation).unwrap_err();
        assert!(refused.contains("already exists"), "{refused}");
        assert!(refused.contains("existing presentation"), "{refused}");
        assert_eq!(std::fs::read(&existing).unwrap(), b"keep me");

        let refused = blank_destination(
            directory.path().join("deck.potx"),
            BlankDocument::Presentation,
        )
        .unwrap_err();
        assert_eq!(
            refused,
            "Blank Workbench presentations must use the .pptx file type."
        );
        let refused = blank_destination(
            directory.path().join("model.pptx"),
            BlankDocument::Spreadsheet,
        )
        .unwrap_err();
        assert_eq!(
            refused,
            "Blank Workbench spreadsheets must use the .xlsx file type."
        );
    }

    #[test]
    fn blank_word_files_open_in_their_native_readers() {
        let dir = tempfile::tempdir().unwrap();
        for ext in ["docx", "pdf"] {
            let path = dir.path().join(format!("blank.{ext}"));
            let result = create_blank_word(&path, BlankDocument::from_kind(ext).unwrap()).unwrap();
            assert_eq!(result.format, ext);
            if ext == "docx" {
                let doc =
                    crate::glass_docx::DocxDocument::open(std::fs::read(path).unwrap()).unwrap();
                assert!(!doc.descriptor().paragraphs.is_empty());
            } else {
                crate::glass_pdf::open_file(&path).unwrap();
            }
        }
    }

    #[test]
    fn blank_document_kinds_name_their_one_file_type() {
        assert_eq!(
            BlankDocument::from_kind("slides").unwrap().extension(),
            "pptx"
        );
        assert_eq!(
            BlankDocument::from_kind("spreadsheet").unwrap().extension(),
            "xlsx"
        );
        assert!(BlankDocument::from_kind("word")
            .unwrap_err()
            .contains("WORD is currently an unsupported blank document type"));
    }
}
