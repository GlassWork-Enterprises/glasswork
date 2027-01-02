//! Spreadsheet model export: the one surgery-first path shared by the UI
//! export command (`artifact_mode_export`) and the agent tool
//! (`spreadsheet_edit`'s export arm), so a user click and an agent call produce
//! the same file with the same fidelity story.

use crate::spreadsheet::a1::parse_cell_ref;
use crate::spreadsheet::operation::{SpreadsheetOperationContext, SpreadsheetOperationPhase};
use crate::spreadsheet::ops::{SheetVisibility, SpreadsheetChartPlacement};
use crate::storage::artifact_versions::{
    publish_artifact_with, publish_artifact_with_validation, ArtifactPublication,
};
use crate::storage::spreadsheet_model::{self, SpreadsheetModelRecord};
use chrono::Utc;
use rust_xlsxwriter::{
    Color, Format, FormatAlign, FormatBorder, FormatUnderline, Formula, Note, Workbook,
};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// On-save backups kept per model. Every export that overwrites an
/// existing file copies the current bytes aside first (Track G: never
/// overwrite an original without a copy); oldest beyond this cap are
/// pruned.
const EXPORT_BACKUPS_PER_MODEL: usize = 10;

/// Export a model to XLSX, preferring zip surgery: when the imported
/// package was retained, the export patches the original workbook in place
/// so unmodeled fidelity (source-package styles, widths, themes, macros, media,
/// pivot caches) survives byte-for-byte — structural edits and sheet
/// add/rename/delete included (styles land at their shifted positions,
/// sheet wiring is patched, and merges, reference-free conditional formats
/// and validations, hyperlinks, and notes move with their cells). Retained
/// anchors surgery cannot move safely, and anchors elsewhere that point into
/// a moved sheet, stay as written and ride the receipt as typed
/// `kept_anchors`. The message is derived from them (counts per kind and the
/// first few by name) and the agent's export result carries every one as
/// `keptAnchors`; the Workbench save notice does not show them yet. An Excel
/// table the move reaches, or an unreadable range, on a moved sheet sends the
/// export to a rebuild that always needs consent and names what it loses. Ordinary surgery errors fall back to rebuilding
/// the workbook from the model with rust_xlsxwriter. Known preservation
/// blockers stop publication, including when `confirm_rebuild` is true. The returned message
/// states which path ran.
///
/// Write-back rails (shared with the UI export button — both flow through
/// here): an existing target is backed up before it is overwritten and
/// refused when its bytes match neither the import nor a prior export of
/// this model; the model's own source path additionally refuses truncated
/// models and non-patchable source formats. `confirm_rebuild` is the
/// user's consent to a lossy rebuild, required whenever the rebuilt file
/// would lack retained parts of the original (charts, pivots, macros, …)
/// or would replace the imported original. Without it the export stops
/// with `ModelExportError::NeedsRebuildConsent` before anything is written
/// or backed up; the retry with `confirm_rebuild: true` proceeds (a
/// per-call flag, so the consent is named, typed, and visible in the call).
pub fn export_model_xlsx(
    model_id: &str,
    snapshot_id: Option<&str>,
    path: &Path,
    confirm_rebuild: bool,
) -> Result<String, String> {
    export_model_xlsx_with_context(
        model_id,
        snapshot_id,
        path,
        confirm_rebuild,
        &SpreadsheetOperationContext::default(),
    )
}

pub fn export_model_xlsx_with_context(
    model_id: &str,
    snapshot_id: Option<&str>,
    path: &Path,
    confirm_rebuild: bool,
    context: &SpreadsheetOperationContext,
) -> Result<String, String> {
    export_model_artifact(
        path,
        ModelExportRequest {
            model_id,
            snapshot_id,
            sheet_name: None,
            format: "xlsx",
            confirm_rebuild,
        },
        ArtifactPublication::Replace,
        context,
        // The user picked this destination in the export dialog.
        |_| Ok(()),
    )
    .map(|receipt| receipt.message)
    .map_err(|error| error.to_string())
}

/// Format selection and model state stay separate from output publication.
/// Callers choosing a default name use NewVersion and record the returned path.
pub struct ModelExportRequest<'a> {
    pub model_id: &'a str,
    pub snapshot_id: Option<&'a str>,
    pub sheet_name: Option<&'a str>,
    pub format: &'a str,
    pub confirm_rebuild: bool,
}

/// What an export published.
#[derive(Debug)]
pub struct ModelExportReceipt {
    pub path: PathBuf,
    pub message: String,
    /// User-facing calculation limits, separate from the detailed export path.
    pub calculation_note: String,
    /// Feature parts of the retained original package (charts, drawings,
    /// media, pivots, macros, …) that a rebuilt workbook no longer carries,
    /// by part name. Empty when the export patched the package or copied
    /// it verbatim, and when no package was retained.
    pub dropped_parts: Vec<String>,
    /// Retained anchors (conditional formats, names, filters, …) a surgery
    /// export left as written after rows, columns or sheets changed.
    /// The message is derived from these; empty for every other export.
    pub kept_anchors: Vec<super::KeptAnchorWarning>,
}

/// What a rebuilt workbook would lose, reported INSTEAD of writing it. Both
/// the UI and the agent read these fields; neither parses the message.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RebuildConsent {
    /// Plain names for `dropped_parts` ("2 charts", "macros (VBA)").
    pub lost_features: Vec<String>,
    /// Retained feature parts the rebuilt file would not carry, measured
    /// from the rebuilt staging file.
    pub dropped_parts: Vec<String>,
    /// The rebuilt file would replace the imported original (a backup of
    /// it is taken first).
    pub overwrites_original: bool,
    /// Why the workbook has to be rebuilt instead of patched.
    pub reason: String,
}

impl std::fmt::Display for RebuildConsent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Needs confirmation: this export has to rebuild the workbook because {}",
            self.reason
        )?;
        if self.overwrites_original {
            write!(
                f,
                ", and the rebuilt file would replace the imported original (a backup of it \
                 is saved first)"
            )?;
        }
        write!(f, ".")?;
        if !self.lost_features.is_empty() {
            write!(
                f,
                " The rebuilt file would not include: {}.",
                self.lost_features.join(", ")
            )?;
        }
        write!(
            f,
            " Values, formulas, defined names, sheet names, GlassWork-created charts, cell \
             styles, and number formats survive a rebuild; unmodeled source formatting and \
             comments do not. Nothing was written."
        )
    }
}

/// Why a model export did not publish.
#[derive(Debug)]
pub enum ModelExportError {
    DateSystem(super::date_system::DateSystemError),
    /// The rebuild needs the user's consent; nothing was written or backed
    /// up. Re-run with `confirm_rebuild` once the user agrees.
    NeedsRebuildConsent(RebuildConsent),
    /// A known retained What-If feature would be lost. Keep the reason typed
    /// until the UI boundary; sheet labels are not error categories.
    WhatIfDataTablePreservationBlocked(String),
    Failed(String),
}

impl std::fmt::Display for ModelExportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ModelExportError::DateSystem(error) => error.fmt(f),
            ModelExportError::NeedsRebuildConsent(consent) => consent.fmt(f),
            ModelExportError::WhatIfDataTablePreservationBlocked(detail)
            | ModelExportError::Failed(detail) => f.write_str(detail),
        }
    }
}

impl From<super::xlsx_surgery::DataTableRebuildError> for ModelExportError {
    fn from(error: super::xlsx_surgery::DataTableRebuildError) -> Self {
        match error {
            super::xlsx_surgery::DataTableRebuildError::Blocked(detail) => {
                Self::WhatIfDataTablePreservationBlocked(detail)
            }
            super::xlsx_surgery::DataTableRebuildError::InspectionFailed(detail) => {
                Self::Failed(detail)
            }
        }
    }
}

impl From<String> for ModelExportError {
    fn from(error: String) -> Self {
        ModelExportError::Failed(error)
    }
}

/// `validate` judges every name the allocator selects before it is committed:
/// agent exports pass their run's `PublicationRefusalCheck`; a destination the
/// user picked in the UI has nothing left to judge.
pub fn export_model_artifact(
    path: &Path,
    request: ModelExportRequest<'_>,
    publication: ArtifactPublication,
    context: &SpreadsheetOperationContext,
    validate: impl FnMut(&Path) -> Result<(), String>,
) -> Result<ModelExportReceipt, ModelExportError> {
    super::date_system::require_model(request.model_id).map_err(ModelExportError::DateSystem)?;
    context
        .report(
            SpreadsheetOperationPhase::Exporting,
            Some(0),
            None,
            "Preparing workbook export",
        )
        .map_err(|error| error.to_string())?;
    if !matches!(request.format, "xlsx" | "csv") {
        return Err(format!("Unsupported spreadsheet export format '{}'", request.format).into());
    }
    {
        let owner = crate::storage::spreadsheet_access::owner(request.model_id);
        let _access = owner.lock();
        spreadsheet_model::repair_projection_from_ledger(request.model_id)
            .map_err(|error| format!("Could not recover spreadsheet state for export: {error}"))?;
        if request.format == "xlsx" {
            calculate_formula_kinds(request.model_id);
        }
    }
    let mut calculation_note = String::new();
    let mut rendered_snapshot_id = None;
    let mut rendered_sequence = None;
    let target = match publication {
        ArtifactPublication::Replace => {
            prepare_export_target(request.model_id, path, request.format)?
        }
        ArtifactPublication::NewVersion => ExportTarget {
            record: spreadsheet_model::get_model_record(request.model_id)
                .map_err(|error| format!("Could not read spreadsheet model record: {error}"))?,
            is_write_back: false,
            replaces_existing: false,
        },
    };
    let mut typed_refusal = None;
    let mut backup_path = None;
    let write = |staging: &Path| {
        context
            .report(
                SpreadsheetOperationPhase::Exporting,
                None,
                None,
                "Writing workbook export",
            )
            .map_err(|error| error.to_string())?;
        // Publication allocation/progress may wait for other exporters.
        // Own only the consistent staging read, not those external waits.
        let owner = crate::storage::spreadsheet_access::owner(request.model_id);
        let _access = owner.lock();
        let (snapshot_id, ledger_sequence) =
            spreadsheet_model::model_ledger_identity(request.model_id)
                .map_err(|error| error.to_string())?;
        rendered_snapshot_id = request.snapshot_id.map(str::to_owned).or(snapshot_id);
        rendered_sequence = Some(ledger_sequence);
        calculation_note = calculation_limit_note(request.model_id)?;
        let rendered = match request.format {
            "xlsx" => render_model_xlsx(
                request.model_id,
                request.snapshot_id,
                staging,
                request.confirm_rebuild,
                context,
                &target,
            ),
            _ => render_model_csv(
                request.model_id,
                request.sheet_name,
                staging,
                context,
                &target,
            )
            .map(|message| (message, Vec::new(), Vec::new()))
            .map_err(ModelExportError::from),
        };
        // Publication speaks String; the typed refusal travels beside it.
        let rendered = rendered.map_err(|error| {
            let message = error.to_string();
            match error {
                ModelExportError::Failed(_) => {}
                refusal => typed_refusal = Some(refusal),
            }
            message
        })?;
        context.checkpoint().map_err(|error| error.to_string())?;
        // Back up only an export that is about to publish: a refused or
        // failed render leaves nothing behind. A failed backup aborts.
        if target.replaces_existing {
            backup_path = Some(backup_before_overwrite(&target.record, path)?);
        }
        Ok(rendered)
    };
    let published = if request.format == "xlsx" {
        crate::storage::workbook_staging::publish(
            crate::storage::db::app_data_dir().as_deref(),
            path,
            publication,
            write,
            validate,
        )
    } else {
        publish_artifact_with_validation(path, publication, None, write, validate)
    };
    if let Some(refusal) = typed_refusal {
        return Err(refusal);
    }
    let (output, (message, dropped_parts, kept_anchors)) =
        published.map_err(|error| with_backup_note(error, backup_path.as_deref()))?;
    record_export_written(
        request.model_id,
        rendered_snapshot_id.as_deref(),
        rendered_sequence,
        request.format,
        &output,
    );
    context.report_committed(None, None, "Workbook export complete");
    Ok(ModelExportReceipt {
        path: output,
        message: format!("{message}{calculation_note}"),
        calculation_note,
        dropped_parts,
        kept_anchors,
    })
}

/// The saved bytes can faithfully retain a cache without the engine being
/// able to refresh it. Disclose that separately from package preservation on
/// both UI and agent exports; the same cell diagnostics ride the manifest.
fn calculation_limit_note(model_id: &str) -> Result<String, String> {
    let result = spreadsheet_model::query_model(
        model_id,
        &format!(
            "SELECT COUNT(*) AS count FROM diagnostics \
             WHERE diagnostic_kind = 'formula_error' AND {}",
            super::engine_failure_message_sql("message")
        ),
        1,
    )
    .map_err(|error| format!("Could not read calculation limitations: {error}"))?;
    let count = result
        .rows
        .first()
        .and_then(|row| row.first())
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let mut note = if count > 0 {
        format!(" Calculation limitation: {count} formula cell(s) could not be recalculated by GlassWork. Retained cached results may be stale, including affected dependents; these results are not verified as current. Inspect the workbook diagnostics before relying on them.")
    } else {
        String::new()
    };
    let data_tables: usize = spreadsheet_model::model_import_warnings(model_id)
        .map_err(|error| format!("Could not read import calculation limitations: {error}"))?
        .iter()
        .filter_map(|warning| match warning {
            crate::sheet_core::ops::SpreadsheetImportWarning::UncalculatedDataTables {
                formula_count,
                ..
            } => Some(*formula_count),
            _ => None,
        })
        .sum();
    if data_tables > 0 {
        note.push_str(&format!(" Calculation limitation: the imported workbook contained {data_tables} what-if data-table formula(s). GlassWork does not recalculate data tables, so their results are the imported cached values and may be stale after input edits."));
    }
    Ok(note)
}

/// XLSX caches carry their kind (`t="e"`/`t="str"`), which only the engine
/// or the source may state, never the spelling of the cache. Best-effort,
/// like the import warm-up: if the engine cannot load, the export proceeds
/// and unknown kinds stay text.
fn calculate_formula_kinds(model_id: &str) {
    if let Err(error) = super::session::calculate_untyped_formula_results(model_id) {
        tracing::warn!(
            target: "spreadsheet",
            "export could not calculate formula result kinds for {model_id}: {error}"
        );
    }
}

/// Freeze a current model for a native PDF conversion without publishing an
/// intermediate workbook or registering its temporary path as an export.
pub(crate) fn stage_model_workbook(
    model_id: &str,
    path: &Path,
    confirm_rebuild: bool,
) -> Result<(ModelExportReceipt, Option<String>, i64), ModelExportError> {
    super::date_system::require_model(model_id).map_err(ModelExportError::DateSystem)?;
    let owner = crate::storage::spreadsheet_access::owner(model_id);
    let _access = owner.lock();
    spreadsheet_model::repair_projection_from_ledger(model_id)
        .map_err(|error| error.to_string())?;
    // Before the identity pin: the reconcile appends a ledger event.
    calculate_formula_kinds(model_id);
    let identity =
        spreadsheet_model::model_ledger_identity(model_id).map_err(|error| error.to_string())?;
    let target = ExportTarget {
        record: spreadsheet_model::get_model_record(model_id).map_err(|error| error.to_string())?,
        is_write_back: false,
        replaces_existing: false,
    };
    let context = SpreadsheetOperationContext::default();
    let (message, dropped_parts, kept_anchors) =
        render_model_xlsx(model_id, None, path, confirm_rebuild, &context, &target)?;
    let calculation_note = calculation_limit_note(model_id)?;
    if spreadsheet_model::model_ledger_identity(model_id).map_err(|error| error.to_string())?
        != identity
    {
        return Err("The workbook changed during PDF staging; retry against its current revision. No PDF was published.".to_string().into());
    }
    Ok((
        ModelExportReceipt {
            path: path.to_path_buf(),
            message: format!("{message}{calculation_note}"),
            calculation_note,
            dropped_parts,
            kept_anchors,
        },
        identity.0,
        identity.1,
    ))
}

fn render_model_xlsx(
    model_id: &str,
    snapshot_id: Option<&str>,
    path: &Path,
    confirm_rebuild: bool,
    context: &SpreadsheetOperationContext,
    target: &ExportTarget,
) -> Result<(String, Vec<String>, Vec<super::KeptAnchorWarning>), ModelExportError> {
    let truncation_note = truncation_export_note(target);
    let recorded_package = spreadsheet_model::model_recorded_source_package(model_id)
        .map_err(|error| format!("Could not read spreadsheet source package: {error}"))?;
    let mut surgery_error = None;
    let fallback = match recorded_package.as_deref() {
        None => WorkbookExportFallback::NoSourcePackage,
        Some(package) if !Path::new(package).is_file() => {
            WorkbookExportFallback::RetainedPackageMissing
        }
        Some(package) => {
            // Unedited-save idempotence (the GenOffice bar: an unedited save
            // is byte-identical to what was opened). Zero applied batches
            // means the projection IS the import truth, so the retained
            // source package is the perfect export: copy it verbatim — no
            // calcChain strip, no calcPr companion, no provenance manifest,
            // and no truncation caveat (the copy carries the COMPLETE
            // original, including any rows the import cap cut from the
            // model). Snapshot-targeted exports keep the surgery path: a
            // snapshot is model state, not the file. A storage error falls
            // through to surgery — the safe direction.
            if snapshot_id.is_none()
                && spreadsheet_model::model_applied_batches(model_id).unwrap_or(usize::MAX) == 0
            {
                let temp = export_temp_path(path);
                std::fs::copy(Path::new(package), &temp).map_err(|error| {
                    let _ = std::fs::remove_file(&temp);
                    format!("Could not stage unedited export: {error}")
                })?;
                if let Err(error) = context.checkpoint() {
                    let _ = std::fs::remove_file(&temp);
                    return Err(error.to_string().into());
                }
                crate::utils::commit_sibling_temp_file(&temp, path).map_err(|error| {
                    let _ = std::fs::remove_file(&temp);
                    format!("Could not write unedited export: {error}")
                })?;
                return Ok((
                    "Unedited export: the workbook has no applied edits, so the file is a \
                     byte-identical copy of the imported original."
                        .to_string(),
                    Vec::new(),
                    Vec::new(),
                ));
            }
            // Single-commit contract (Windows round 3 finding #5): surgery,
            // manifest embed, and format verification all run against a
            // SIBLING TEMP, then one atomic replace lands the destination.
            // The old shape committed the destination and then rewrote it
            // in place seconds later — in a Dropbox folder, that second
            // write raced the sync client's fresh handle on the first and
            // died with ERROR_ACCESS_DENIED.
            let surgery_temp = export_temp_path(path);
            context
                .report(
                    SpreadsheetOperationPhase::Exporting,
                    None,
                    None,
                    "Patching the retained workbook package",
                )
                .map_err(|error| error.to_string())?;
            // The manifest's size counts against what the patched package
            // may hold, so the patch may ask for it first. The part is then
            // kept for embedding, as its text: the manifest of a large
            // workbook takes seconds to build and, held as a value through
            // the patch, several times its size in memory.
            let measured_part: std::cell::RefCell<Option<String>> = Default::default();
            let manifest_bytes = || {
                let manifest = spreadsheet_model::build_export_manifest(model_id, snapshot_id)?;
                let part = super::xlsx_manifest::manifest_part(&manifest)?;
                let bytes = part.len() as u64;
                *measured_part.borrow_mut() = Some(part);
                Ok(bytes)
            };
            match super::export_model_with_surgery(
                model_id,
                Path::new(package),
                &surgery_temp,
                &manifest_bytes,
            ) {
                Ok(surgery) => {
                    let staged = (|| -> Result<(), String> {
                        context.checkpoint().map_err(|error| error.to_string())?;
                        // A measured part is complete unless the patch
                        // moved cells, which the manifest must then record.
                        let measured = measured_part
                            .take()
                            .filter(|_| surgery.moved_sheets.is_empty());
                        if let Some(part) = measured {
                            super::xlsx_manifest::embed_manifest_part(&surgery_temp, part)
                                .map_err(|error| {
                                    format!("Could not embed spreadsheet model manifest: {error}")
                                })?;
                            super::xlsx_manifest::verify_exported_package(&surgery_temp)?;
                            verify_model_number_formats(&surgery_temp, model_id)?;
                            context.checkpoint().map_err(|error| error.to_string())?;
                            return crate::utils::commit_sibling_temp_file(&surgery_temp, path)
                                .map_err(|error| format!("Could not write export: {error}"));
                        }
                        let mut manifest =
                            spreadsheet_model::build_export_manifest(model_id, snapshot_id)
                                .map_err(|error| {
                                    format!("Could not build spreadsheet model manifest: {error}")
                                })?;
                        if !surgery.moved_sheets.is_empty() {
                            let structure = super::xlsx_manifest::SourceStructure {
                                source_sha256: super::xlsx_manifest::file_sha256(Path::new(
                                    package,
                                ))
                                .map_err(|error| {
                                    format!("Could not read the source workbook: {error}")
                                })?,
                                sheets: surgery.moved_sheets.clone(),
                            };
                            manifest[super::xlsx_manifest::SOURCE_STRUCTURE_KEY] =
                                serde_json::json!(structure);
                        }
                        super::xlsx_manifest::embed_xlsx_manifest(&surgery_temp, &manifest)
                            .map_err(|error| {
                                format!("Could not embed spreadsheet model manifest: {error}")
                            })?;
                        // Whatever the model holds, the staged package must
                        // still be one another reader opens.
                        super::xlsx_manifest::verify_exported_package(&surgery_temp)?;
                        verify_model_number_formats(&surgery_temp, model_id)?;
                        context.checkpoint().map_err(|error| error.to_string())?;
                        crate::utils::commit_sibling_temp_file(&surgery_temp, path)
                            .map_err(|error| format!("Could not write export: {error}"))
                    })();
                    if let Err(error) = staged {
                        let _ = std::fs::remove_file(&surgery_temp);
                        return Err(error.into());
                    }
                    return Ok((
                        surgery_export_message(&surgery, truncation_note),
                        Vec::new(),
                        surgery.kept_anchors,
                    ));
                }
                Err(error) => {
                    let _ = std::fs::remove_file(&surgery_temp);
                    if let Some(header) =
                        error.downcast_ref::<super::xlsx_surgery::TableHeaderEdit>()
                    {
                        return Err(header.to_string().into());
                    }
                    let blocked = error.downcast_ref::<super::xlsx_surgery::AnchorRemapBlocked>();
                    let fallback = match blocked {
                        Some(blocked) => WorkbookExportFallback::AnchorsBlocked(blocked.clone()),
                        None => WorkbookExportFallback::SurgeryFailed {
                            error: error.to_string(),
                        },
                    };
                    surgery_error = Some(error);
                    fallback
                }
            }
        }
    };
    // Every road to a rebuild passes the same data-table decision, whether
    // surgery failed, the retained package vanished, or none was retained.
    super::xlsx_surgery::ensure_rebuild_preserves_data_tables(
        model_id,
        recorded_package.as_deref().map(Path::new),
        surgery_error.as_deref(),
    )?;
    // The user-facing reason is DERIVED from the typed fallback above, so
    // the message text and the decision stay in lockstep by construction.
    let fallback_reason = fallback.describe();
    if fallback != WorkbookExportFallback::NoSourcePackage {
        tracing::warn!("Spreadsheet export for {model_id} is rebuilding because {fallback_reason}");
    }
    let rebuild_notes = write_model_xlsx_rebuilt(path, model_id, snapshot_id, context)?;
    // What the rebuild dropped is measured, not asserted: the retained
    // package's feature parts that the rebuilt staging file no longer
    // carries.
    // Worksheet content is measured the same way: merges, conditional
    // formats and validations live inside parts both packages hold.
    let (dropped_parts, dropped_in_sheets) = match recorded_package.as_deref().map(Path::new) {
        Some(package) if package.is_file() => (
            super::package_integrity::dropped_feature_parts(package, path)?,
            super::package_integrity::dropped_sheet_features(package, path)?,
        ),
        _ => (Vec::new(), Vec::new()),
    };
    // The one consent rule: a rebuild that loses retained parts or
    // worksheet content, that replaces the imported original, or that a
    // blocked anchor forced waits for the user. One that loses nothing to
    // a new path does not ask.
    let overwrites_original = target.rebuild_overwrites_original();
    let consent_required = overwrites_original
        || !dropped_parts.is_empty()
        || !dropped_in_sheets.is_empty()
        || fallback.always_needs_consent();
    if !confirm_rebuild && consent_required {
        let mut lost_features = fallback.lost_features(&dropped_parts);
        // An anchor block already names the worksheet feature that forced
        // it ("conditional formatting on 'Model'"); do not count it again.
        let measured: Vec<String> = dropped_in_sheets
            .into_iter()
            .filter(|counted| {
                let kind = counted
                    .split_once(' ')
                    .map_or(counted.as_str(), |(_, kind)| kind)
                    .trim_end_matches('s');
                !lost_features.iter().any(|named| named.contains(kind))
            })
            .collect();
        lost_features.extend(measured);
        return Err(ModelExportError::NeedsRebuildConsent(RebuildConsent {
            lost_features,
            dropped_parts,
            overwrites_original,
            reason: fallback_reason,
        }));
    }
    // A CSV or TSV holds nothing but its cells, so a workbook made from one
    // has nothing to lose and needs no warning about a rebuild.
    if fallback == WorkbookExportFallback::NoSourcePackage
        && target
            .record
            .source_path
            .as_deref()
            .is_some_and(|source| source_extension_is_delimited(Path::new(source)))
    {
        return Ok((
            format!(
                "Spreadsheet exported with formulas, formatting, comments, and provenance \
                 metadata.{}{truncation_note}",
                rebuild_notes.note()
            ),
            Vec::new(),
            Vec::new(),
        ));
    }
    // Keep this list in lockstep with what write_model_xlsx_rebuilt writes:
    // values, formulas with cached results, defined names, sheet names and order,
    // GlassWork-created charts, cell styles, authored number formats,
    // modeled dimensions and comments as Excel Notes, and
    // the hidden provenance sheets — nothing else survives a rebuild.
    Ok((
        format!(
            "Rebuilt workbook: {fallback_reason}. Values, formulas, defined names, sheet names, \
             GlassWork-created charts, GlassWork-applied cell styles and number formats, \
             modeled row/column sizes, modeled comments as Excel Notes, and provenance \
             metadata exported; unmodeled \
             source formatting, comments, macros, and media \
             are not preserved.{}{}{truncation_note}",
            lost_features_note(&dropped_parts, &dropped_in_sheets),
            rebuild_notes.note()
        ),
        dropped_parts,
        Vec::new(),
    ))
}

/// The surgery receipt's prose, DERIVED from its typed outcome: "Lossless
/// in-place export" is claimed only when there is nothing else to say: no
/// retained anchor left behind, no imported chart redrawn, every chart the
/// model holds and every added note written, no reference to a deleted
/// sheet rewritten as #REF!, no part repaired, and no rows cut by a
/// truncated import. A part the export
/// repaired is named, never repaired silently.
fn surgery_export_message(
    surgery: &super::xlsx_surgery::SurgeryExport,
    truncation_note: &str,
) -> String {
    let kept_anchors = &surgery.kept_anchors;
    let repair_note = if surgery.repaired_parts.is_empty() {
        String::new()
    } else {
        format!(
            " Repaired {}: an earlier GlassWork export left its relationships prefix \
             undeclared, which other spreadsheet apps refuse.",
            counted_parts(&surgery.repaired_parts)
        )
    };
    let escape_note = if surgery.escaped_parts.is_empty() {
        String::new()
    } else {
        format!(
            " Repaired {}: characters XML does not allow were stored raw, which other \
             spreadsheet apps refuse; they are written as Excel's _xHHHH_ escapes.",
            counted_parts(&surgery.escaped_parts)
        )
    };
    let deleted_note = if surgery.deleted_sheet_references.is_empty() {
        String::new()
    } else {
        format!(
            " References to deleted sheets now read #REF!, as Excel writes them, in {}.",
            counted_parts(&surgery.deleted_sheet_references)
        )
    };
    let shortfall = format!(
        "{}{}",
        shortfall_note(surgery),
        super::xlsx_chart::unwritten_charts_note(&surgery.unwritten_charts)
    );
    let notes = format!("{shortfall}{deleted_note}{repair_note}{escape_note}{truncation_note}");
    let worksheets = worksheets_note(surgery);
    if kept_anchors.is_empty() && notes.is_empty() {
        return format!(
            "Lossless in-place export: patched the original workbook package. {worksheets} \
             Macros, media, and other unmodeled parts are preserved byte-for-byte."
        );
    }
    if kept_anchors.is_empty() {
        return format!(
            "In-place export: patched the original workbook package. {worksheets} Macros, \
             media, and other unmodeled parts are preserved.{notes}"
        );
    }
    // Counts per kind, then the first few by name: the typed `keptAnchors`
    // carries every one, so the prose stays short however many there are.
    let mut kinds: BTreeMap<super::KeptAnchor, usize> = BTreeMap::new();
    for warning in kept_anchors {
        *kinds.entry(warning.anchor).or_default() += 1;
    }
    let kinds: Vec<String> = kinds
        .into_iter()
        .map(|(anchor, count)| format!("{} ({count})", anchor.describe()))
        .collect();
    let named: Vec<String> = kept_anchors
        .iter()
        .take(NAMED_ITEMS)
        .map(ToString::to_string)
        .collect();
    let unnamed = kept_anchors.len() - named.len();
    let listed = if unnamed == 0 {
        format!("They are: {}.", named.join("; "))
    } else {
        format!(
            "The first {} are: {}; {unnamed} more are listed in the export result's keptAnchors.",
            named.len(),
            named.join("; ")
        )
    };
    format!(
        "In-place export with kept anchors: patched the original workbook package, but rows, \
         columns, or sheets changed and {} retained item(s) were left as written. By kind: \
         {}. {listed} Check them in Excel. {worksheets} Macros, media, and other unmodeled \
         parts are preserved.{notes}",
        kept_anchors.len(),
        kinds.join("; ")
    )
}

/// Which worksheets the export wrote from the model and which it copied.
/// A written worksheet keeps its formatting and every cell that holds a
/// value or a style, but is not the original's bytes: saying "preserved"
/// of all of them overstated it.
fn worksheets_note(surgery: &super::xlsx_surgery::SurgeryExport) -> String {
    let sheets = |count: usize| {
        if count == 1 {
            "worksheet"
        } else {
            "worksheets"
        }
    };
    match (surgery.written_worksheets, surgery.kept_worksheets) {
        (0, kept) => format!("All {kept} {} are byte-identical.", sheets(kept)),
        (written, 0) => format!(
            "{written} {} rewritten from the model with formatting kept.",
            if written == 1 {
                "worksheet was"
            } else {
                "worksheets were"
            }
        ),
        (written, kept) => format!(
            "{written} of {} worksheets rewritten from the model with formatting kept; \
             the other {kept} {} byte-identical.",
            written + kept,
            if kept == 1 { "is" } else { "are" }
        ),
    }
}

/// What the in-place export changed or left out beyond kept anchors: the
/// imported charts it redrew and the added notes it did not write.
fn shortfall_note(surgery: &super::xlsx_surgery::SurgeryExport) -> String {
    let mut note = String::new();
    if !surgery.redrawn_charts.is_empty() {
        let count = surgery.redrawn_charts.len();
        note.push_str(&format!(
            " Redrew {count} imported chart{} the edit changed ({}) from GlassWork's chart \
             settings: {} original colors, fonts, and spacing are not kept.",
            if count == 1 { "" } else { "s" },
            surgery.redrawn_charts.join(", "),
            if count == 1 { "its" } else { "their" },
        ));
    }
    if !surgery.unwritten_notes.is_empty() {
        let named: Vec<String> = surgery
            .unwritten_notes
            .iter()
            .map(|note| format!("{}!{} ({})", note.sheet, note.cell, note.reason))
            .collect();
        let citations = surgery
            .unwritten_notes
            .iter()
            .filter(|note| note.cites_source)
            .count();
        let citations = match citations {
            0 => String::new(),
            1 => ", 1 of them a source citation".to_string(),
            count => format!(", {count} of them source citations"),
        };
        note.push_str(&format!(
            " Did not write {} added note(s){citations}: {}.",
            named.len(),
            named.join("; ")
        ));
    }
    note
}

/// "2 parts (a, b)": a count the reader can trust, then every part.
fn counted_parts(parts: &[String]) -> String {
    format!(
        "{} part{} ({})",
        parts.len(),
        if parts.len() == 1 { "" } else { "s" },
        parts.join(", ")
    )
}

/// How many kept anchors, cells or names the export message names one by
/// one.
const NAMED_ITEMS: usize = 5;

/// Names what a rebuild dropped in the receipt's prose, in plain words;
/// the part names ride the typed receipt.
fn lost_features_note(dropped: &[String], dropped_in_sheets: &[String]) -> String {
    let mut lost = super::package_integrity::plain_feature_names(dropped);
    lost.extend(dropped_in_sheets.iter().cloned());
    if lost.is_empty() {
        return String::new();
    }
    format!(" The rebuilt file does not include: {}.", lost.join(", "))
}

/// Why an export took the rebuilt-workbook path instead of patching the
/// retained package. The user-facing messages are DERIVED from this value
/// (`describe()`), so the reason a rebuild happened is a typed fact that
/// tests and callers can match on — not a substring of a prose message.
/// A fallback is never console-only: the warning log at the decision point
/// and the returned message both name the variant.
#[derive(Debug, Clone, PartialEq, Eq)]
enum WorkbookExportFallback {
    /// No original package was retained: the workbook was created in
    /// GlassWork, or its import could not keep a copy.
    NoSourcePackage,
    /// A package was retained at import but its file is gone.
    RetainedPackageMissing,
    /// The in-place surgery patch failed; carries the underlying error.
    SurgeryFailed { error: String },
    /// Rows or columns moved under a retained anchor surgery can neither
    /// move nor safely keep (an Excel table, an unreadable range). Unlike a
    /// plain surgery failure, this rebuild always needs the user's consent.
    AnchorsBlocked(super::xlsx_surgery::AnchorRemapBlocked),
}

impl WorkbookExportFallback {
    /// Short clause embedded in the user-facing export messages.
    fn describe(&self) -> String {
        match self {
            WorkbookExportFallback::NoSourcePackage => {
                "no original package was retained to patch (the workbook was created in \
                 GlassWork, or its original could not be copied at import)"
                    .to_string()
            }
            WorkbookExportFallback::RetainedPackageMissing => {
                "the retained copy of the imported original is missing, so there is no package \
                 to patch"
                    .to_string()
            }
            WorkbookExportFallback::SurgeryFailed { error } => {
                format!("the in-place patch failed ({error})")
            }
            WorkbookExportFallback::AnchorsBlocked(blocked) => blocked.to_string(),
        }
    }

    /// Whether this rebuild waits for consent even when it would drop no
    /// retained part and writes a new path.
    fn always_needs_consent(&self) -> bool {
        matches!(self, WorkbookExportFallback::AnchorsBlocked(_))
    }

    /// Plain names for what this rebuild loses: the retained feature parts
    /// it drops and, for an anchor block, the worksheet feature that forced
    /// it (unless that feature is a dropped part already named), so an
    /// anchor block's consent never names nothing.
    fn lost_features(&self, dropped_parts: &[String]) -> Vec<String> {
        let mut features = super::package_integrity::plain_feature_names(dropped_parts);
        if let WorkbookExportFallback::AnchorsBlocked(blocked) = self {
            if !blocked.loss_is_a_part() || features.is_empty() {
                features.insert(0, blocked.lost_feature());
            }
        }
        features
    }
}

/// Export a model's first sheet as CSV. Values only, by design. Shares the
/// write-back rails with the XLSX path: backup before overwrite, foreign-
/// edit refusal, truncated-model refusal on the source path.
pub fn export_model_csv(model_id: &str, path: &Path) -> Result<String, String> {
    export_model_csv_with_context(model_id, path, &SpreadsheetOperationContext::default())
}

pub fn export_model_csv_with_context(
    model_id: &str,
    path: &Path,
    context: &SpreadsheetOperationContext,
) -> Result<String, String> {
    export_model_sheet_csv_with_context(model_id, None, path, context)
}

/// Export one named sheet (or the first sheet when omitted) as CSV.
pub fn export_model_sheet_csv(
    model_id: &str,
    sheet_name: Option<&str>,
    path: &Path,
) -> Result<String, String> {
    export_model_sheet_csv_with_context(
        model_id,
        sheet_name,
        path,
        &SpreadsheetOperationContext::default(),
    )
}

pub fn export_model_sheet_csv_with_context(
    model_id: &str,
    sheet_name: Option<&str>,
    path: &Path,
    context: &SpreadsheetOperationContext,
) -> Result<String, String> {
    export_model_artifact(
        path,
        ModelExportRequest {
            model_id,
            snapshot_id: None,
            sheet_name,
            format: "csv",
            confirm_rebuild: false,
        },
        ArtifactPublication::Replace,
        context,
        // The user picked this destination in the export dialog.
        |_| Ok(()),
    )
    .map(|receipt| receipt.message)
    .map_err(|error| error.to_string())
}

fn render_model_csv(
    model_id: &str,
    sheet_name: Option<&str>,
    path: &Path,
    context: &SpreadsheetOperationContext,
    target: &ExportTarget,
) -> Result<String, String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("Failed to create export dir: {error}"))?;
    }
    let sheet_name = sheet_name.map(str::trim).filter(|name| !name.is_empty());
    // Write to a sibling temp file and rename over the target only on full
    // success (the surgery writer's pattern): a mid-write failure must never
    // leave the target truncated or corrupted.
    let temp_path = export_temp_path(path);
    let written = write_model_csv_to(&temp_path, model_id, sheet_name, context).and_then(|sheet| {
        context.checkpoint().map_err(|error| error.to_string())?;
        crate::utils::commit_sibling_temp_file(&temp_path, path).map_err(|error| {
            format!(
                "Failed to move the CSV export into place at {}: {error}",
                path.display()
            )
        })?;
        Ok(sheet)
    });
    let sheet = match written {
        Ok(sheet) => sheet,
        Err(error) => {
            let _ = std::fs::remove_file(&temp_path);
            return Err(error);
        }
    };
    Ok(format!(
        "Exported sheet '{sheet}' as CSV (values only; formulas, formatting, and other sheets \
         are not included).{}",
        truncation_export_note(target)
    ))
}

/// The CSV byte writer, pointed at the export's temp file. Returns the name of
/// the sheet it wrote, and fails unless it wrote every row that sheet holds.
fn write_model_csv_to(
    path: &Path,
    model_id: &str,
    sheet_name: Option<&str>,
    context: &SpreadsheetOperationContext,
) -> Result<String, String> {
    let mut writer = csv::Writer::from_path(path)
        .map_err(|error| format!("Failed to open CSV export: {error}"))?;
    let mut rows_written = 0usize;
    let (sheet, row_count) = spreadsheet_model::stream_sheet_rows(model_id, sheet_name, |row| {
        if rows_written.is_multiple_of(256) {
            context.checkpoint()?;
        }
        writer
            .write_record(row)
            .map_err(|error| format!("Failed to write CSV row: {error}"))?;
        rows_written += 1;
        Ok(())
    })
    .map_err(|error| error.to_string())?;
    writer
        .flush()
        .map_err(|error| format!("Failed to flush CSV export: {error}"))?;
    if rows_written != row_count {
        return Err(format!(
            "The CSV export of sheet '{sheet}' is incomplete: {rows_written} of {row_count} \
             rows were written. The file was not saved."
        ));
    }
    Ok(sheet)
}

/// Internal render staging below the publication layer's unique sibling path.
/// Callers never render directly to a user-selected destination.
fn export_temp_path(path: &Path) -> PathBuf {
    path.with_extension(format!(
        "{}.export.tmp",
        path.extension()
            .and_then(|value| value.to_str())
            .unwrap_or("tmp")
    ))
}

/// A failed export names the pre-export backup when one was taken, so the
/// user knows both that the target kept its previous bytes and where the
/// extra copy lives.
fn with_backup_note(error: String, backup: Option<&Path>) -> String {
    match backup {
        Some(backup) => format!(
            "{error} The existing file was not replaced (exports write to a temp file \
             first); a backup of its previous bytes was saved at '{}'.",
            backup.display()
        ),
        None => error,
    }
}

/// The write-back rails, evaluated once before either export format writes
/// a byte. Refusals fire in teaching order: source-path hard refusals
/// first (truncation, non-patchable format), then the foreign-edit check
/// on any existing target. The backup copy of an existing target is taken
/// once the export is ready to publish; its failure ABORTS the export,
/// because writing without the backup would break the
/// never-overwrite-without-a-copy mandate.
struct ExportTarget {
    record: SpreadsheetModelRecord,
    /// The export overwrites the file the model is bound to (its imported
    /// source or created-model target path).
    is_write_back: bool,
    /// The target exists and passed the foreign-edit check, so its bytes
    /// are backed up before they are replaced.
    replaces_existing: bool,
}

impl ExportTarget {
    /// A rebuilt workbook replaces an imported original: `source_hash` is
    /// recorded exactly when a source file existed at import, so a created
    /// model's own target (GlassWork wrote every byte) is not an original.
    fn rebuild_overwrites_original(&self) -> bool {
        self.is_write_back && self.record.source_hash.is_some()
    }
}

/// Honest caveat appended to a truncated model's export success message.
/// Truncated write-backs over the source are refused outright in
/// `prepare_export_target`; exports to any OTHER path proceed — the
/// complete original stays untouched — but the file was produced from a
/// partial view of it, and the reader must know.
fn truncation_export_note(target: &ExportTarget) -> &'static str {
    if target.record.truncated {
        " Note: the model was truncated at import (sheets over the row cap were cut), so \
         this export was produced from that partial view of the source; the original file \
         keeps the complete data."
    } else {
        ""
    }
}

fn prepare_export_target(
    model_id: &str,
    path: &Path,
    export_format: &str,
) -> Result<ExportTarget, String> {
    let record = spreadsheet_model::get_model_record(model_id)
        .map_err(|error| format!("Could not read spreadsheet model record: {error}"))?;
    let is_write_back = record.source_path.as_deref().is_some_and(|source| {
        comparable_export_path(Path::new(source)) == comparable_export_path(path)
    });
    if is_write_back {
        if record.truncated {
            return Err(format!(
                "Refusing to overwrite '{}': the model was truncated at import (sheets over \
                 the row cap were cut), so writing it back would replace the complete file \
                 with partial data. Export to a different path, or re-import with a larger \
                 maxRows and re-apply the changes.",
                path.display()
            ));
        }
        // Only zip packages GlassWork can patch in place (.xlsx/.xlsm)
        // write back as xlsx. An .xls/.xlsb/.ods source would get a lossy
        // rebuilt zip under the original's non-zip extension — a file the
        // original application may refuse to open.
        if export_format == "xlsx" && !source_extension_is_patchable(path) {
            return Err(format!(
                "Refusing to overwrite '{}': the model was imported from a format GlassWork \
                 cannot patch in place, so writing it back would replace the original with a \
                 lossy rebuilt workbook under the wrong extension. Export to a new .xlsx path \
                 instead (for example '{}').",
                path.display(),
                suggest_export_sibling(&path.with_extension("xlsx")).display()
            ));
        }
        // The symmetric gate: a values-only CSV export must never replace a
        // workbook source. Without it, {format:"csv", path:<source>.xlsx}
        // wrote CSV bytes over the imported original — formulas, sheets,
        // formatting, and macros gone behind the file's own name.
        if export_format == "csv" && !source_extension_is_delimited(path) {
            return Err(format!(
                "Refusing to overwrite '{}': the model was not imported from a delimited \
                 file, so writing a values-only CSV back would destroy the original \
                 workbook under its own name. Export to a new .csv path instead (for \
                 example '{}').",
                path.display(),
                suggest_export_sibling(&path.with_extension("csv")).display()
            ));
        }
    }
    let replaces_existing = path.is_file();
    if replaces_existing {
        let on_disk_hash = spreadsheet_model::source_file_hash(path).ok_or_else(|| {
            format!(
                "Could not read '{}' to check it is safe to overwrite.",
                path.display()
            )
        })?;
        let stored_path = comparable_export_path(path);
        let prior_exports = spreadsheet_model::model_export_content_hashes(
            model_id,
            &stored_path.to_string_lossy(),
        )
        .map_err(|error| format!("Could not read the model's export history: {error}"))?;
        let matches_import = record.source_hash.as_deref() == Some(on_disk_hash.as_str());
        if !matches_import && !prior_exports.contains(&on_disk_hash) {
            // Two different conflicts share this check: the model's own
            // source drifted after import, or the target is an unrelated
            // pre-existing file this model never produced. Only the first
            // is fixable by re-importing.
            if is_write_back {
                return Err(format!(
                    "'{}' changed on disk after import (edited outside GlassWork). Export to a \
                     new path (for example '{}') or re-import the file and re-apply the changes.",
                    path.display(),
                    suggest_export_sibling(path).display()
                ));
            }
            return Err(format!(
                "Refusing to overwrite '{}': the file was not created by this spreadsheet \
                 model (it is neither the imported source nor a prior export of it). Export \
                 to a new path instead (for example '{}').",
                path.display(),
                suggest_export_sibling(path).display()
            ));
        }
    }
    Ok(ExportTarget {
        record,
        is_write_back,
        replaces_existing,
    })
}

/// True when the write-back target is a package format zip surgery can
/// patch in place.
fn source_extension_is_patchable(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("xlsx") || ext.eq_ignore_ascii_case("xlsm"))
}

/// True when the write-back target is itself a delimited file, so replacing
/// it with CSV bytes loses nothing it had. Fails closed: a source without a
/// recognizable delimited extension refuses the CSV write-back (the
/// export-as-new-sibling teaching error stays available).
fn source_extension_is_delimited(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("csv") || ext.eq_ignore_ascii_case("tsv"))
}

/// A non-existing sibling of `path` for refusal messages: `name-1.xlsx`,
/// `name-2.xlsx`, ... Falls back to `name-new.ext` if 99 variants exist.
fn suggest_export_sibling(path: &Path) -> PathBuf {
    let stem = path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("export");
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .map(|ext| format!(".{ext}"))
        .unwrap_or_default();
    for suffix in 1..=99u32 {
        let candidate = path.with_file_name(format!("{stem}-{suffix}{extension}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    path.with_file_name(format!("{stem}-new{extension}"))
}

/// Canonical form for target-vs-source and exports-table path comparisons:
/// symlinks resolved when the file exists, otherwise the parent resolved
/// and the filename re-attached (a not-yet-written export target still has
/// to compare equal to the model's bound path).
pub(crate) fn comparable_export_path(path: &Path) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return canonical;
    }
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => std::fs::canonicalize(parent)
            .map(|parent| parent.join(name))
            .unwrap_or_else(|_| path.to_path_buf()),
        _ => path.to_path_buf(),
    }
}

/// Copy the target's current bytes aside before an overwrite, returning the
/// backup's location so later failures can name it. Backups live at
/// `app_data/artifacts/spreadsheet-backups/<model_id>/<UTC timestamp>_
/// <original filename>`; a failure here fails the whole export.
fn backup_before_overwrite(
    record: &SpreadsheetModelRecord,
    path: &Path,
) -> Result<PathBuf, String> {
    let dir = export_backup_dir(record)?;
    std::fs::create_dir_all(&dir).map_err(|error| {
        format!(
            "Export aborted: could not create the backup directory {}: {error}. The existing \
             file was not overwritten.",
            dir.display()
        )
    })?;
    let filename = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("export");
    let timestamp = Utc::now().format("%Y%m%dT%H%M%SZ");
    let candidate = dir.join(format!(
        "{timestamp}_{}_{filename}",
        uuid::Uuid::new_v4().simple()
    ));
    let (backup_path, ()) = publish_artifact_with(&candidate, ArtifactPublication::NewVersion, |staging| {
        std::fs::copy(path, staging).map(|_| ()).map_err(|error| error.to_string())
    }).map_err(|error| {
        format!("Export aborted: could not back up '{}' to {}: {error}. The existing file was not overwritten.", path.display(), candidate.display())
    })?;
    prune_export_backups(&dir, EXPORT_BACKUPS_PER_MODEL);
    Ok(backup_path)
}

/// `app_data/artifacts/spreadsheet-backups/<model_id>`. Derived from the
/// model's DuckDB path (`app_data/artifacts/spreadsheet-models/<id>.duckdb`)
/// because this domain layer has no AppHandle — the same beside-the-data
/// placement `storage::db` uses for pre-migration database backups.
fn export_backup_dir(record: &SpreadsheetModelRecord) -> Result<PathBuf, String> {
    Path::new(&record.duckdb_path)
        .parent()
        .and_then(Path::parent)
        .map(|artifacts_root| {
            artifacts_root
                .join("spreadsheet-backups")
                .join(&record.model_id)
        })
        .ok_or_else(|| {
            format!(
                "Export aborted: cannot derive a backup directory from the model path {}.",
                record.duckdb_path
            )
        })
}

/// Drop backups beyond `keep`: the newest stay, and so does the very first,
/// which holds the file as it was before GlassWork wrote to it. Saving often
/// must not push that one out. Newest-first by modified time (name as
/// tie-break); removal failures only warn, like the database backup pruner.
fn prune_export_backups(dir: &Path, keep: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut backups: Vec<(std::time::SystemTime, String, PathBuf)> = entries
        .filter_map(Result::ok)
        // Other concurrent exporters may still own staging files here.
        .filter(|entry| {
            !entry
                .file_name()
                .to_string_lossy()
                .starts_with(".glasswork-")
        })
        .filter_map(|entry| {
            let modified = entry.metadata().ok()?.modified().ok()?;
            let name = entry.file_name().to_string_lossy().into_owned();
            Some((modified, name, entry.path()))
        })
        .collect();
    backups.sort_by(|a, b| (b.0, &b.1).cmp(&(a.0, &a.1)));
    backups.pop();
    for (_, _, path) in backups.into_iter().skip(keep.saturating_sub(1)) {
        if let Err(error) = std::fs::remove_file(&path) {
            tracing::warn!("Failed to prune spreadsheet export backup {path:?}: {error}");
        }
    }
}

/// Bookkeeping after a successful write: the produced file's content hash
/// into the model's exports table (what allows the next self-overwrite).
/// Best-effort — the export itself already succeeded, so a bookkeeping
/// failure only warns and the conflict check later fails SAFE by refusing
/// the overwrite it can no longer prove is ours.
fn record_export_written(
    model_id: &str,
    snapshot_id: Option<&str>,
    ledger_sequence: Option<i64>,
    format: &str,
    path: &Path,
) {
    let Some(content_hash) = spreadsheet_model::source_file_hash(path) else {
        tracing::warn!(
            "Could not hash spreadsheet export {} for bookkeeping",
            path.display()
        );
        return;
    };
    let stored_path = comparable_export_path(path);
    if let Err(error) = spreadsheet_model::record_model_export(
        model_id,
        snapshot_id,
        format,
        &stored_path.to_string_lossy(),
        &content_hash,
        ledger_sequence,
    ) {
        tracing::warn!("Could not record spreadsheet export of {model_id}: {error}");
    }
}

/// The versioned default for a source-bound model export: the next free
/// `_vNN` sibling of the source, carrying the model's true export extension
/// (`model.xlsx` → `model_v02.xlsx`; an `.xlsm` source keeps `.xlsm`; a csv
/// format export of `model.xlsx` versions `model.csv` → `model_v02.csv`).
/// Shared by the agent tool's omitted-'path' arm and the UI export dialog's
/// suggested filename, so both surfaces default to a new versioned copy and
/// never to overwriting the source.
pub fn versioned_default_export_path(source_path: &str, required_extension: &str) -> PathBuf {
    let source = Path::new(source_path);
    let extension_matches = source
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case(required_extension));
    let base = if extension_matches {
        source.to_path_buf()
    } else {
        source.with_extension(required_extension)
    };
    crate::storage::artifact_versions::next_available_versioned_path(&base)
}

/// File extension for a model export. Macro-enabled workbooks must keep
/// their extension: zip surgery re-emits the original macro-enabled content
/// types, and Excel refuses to open a `.xlsx`-named file whose package
/// declares macros. Known edge: if the sheet set changed, the export falls
/// back to a rebuilt (macro-free) workbook under the `.xlsm` name — Excel
/// warns about the mismatch but opens it; macros were lost to the rebuild
/// either way.
pub fn model_export_extension(model_id: Option<&str>, format: &str) -> String {
    if format != "xlsx" {
        return format.to_string();
    }
    let Some(model_id) = model_id else {
        return format.to_string();
    };
    match spreadsheet_model::model_source_package(model_id) {
        Ok(Some(package))
            if Path::new(&package)
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("xlsm")) =>
        {
            "xlsm".to_string()
        }
        _ => format.to_string(),
    }
}

/// Rebuild a workbook from the model projection with rust_xlsxwriter.
/// The surgery fallback: runs when no original package was retained or the
/// in-place patch failed without a known preservation blocker. Atomic like the surgery writer: the workbook
/// (manifest embedding included) lands in a sibling temp file that is
/// renamed over the target only on full success, so a mid-write failure
/// (disk full, crash) never corrupts or truncates an existing target.
fn write_model_xlsx_rebuilt(
    path: &Path,
    model_id: &str,
    snapshot_id: Option<&str>,
    context: &SpreadsheetOperationContext,
) -> Result<RebuildNotes, String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("Failed to create export dir: {error}"))?;
    }
    let temp_path = export_temp_path(path);
    let written =
        write_model_xlsx_rebuilt_to(&temp_path, model_id, snapshot_id, context).and_then(|notes| {
            context.checkpoint().map_err(|error| error.to_string())?;
            crate::utils::commit_sibling_temp_file(&temp_path, path).map_err(|error| {
                format!(
                    "Failed to move the rebuilt export into place at {}: {error}",
                    path.display()
                )
            })?;
            Ok(notes)
        });
    if written.is_err() {
        let _ = std::fs::remove_file(&temp_path);
    }
    written
}

/// Exercise the alternate writer without changing source provenance.
#[cfg(test)]
pub(super) fn rebuild_verified_model_for_test(model_id: &str, path: &Path) {
    // Test the alternate writer without corrupting provenance to force it.
    super::date_system::require_model(model_id).unwrap();
    write_model_xlsx_rebuilt(
        path,
        model_id,
        None,
        &SpreadsheetOperationContext::default(),
    )
    .unwrap();
}

/// What the rebuild wrote differently from the model, for its message.
#[derive(Debug, Default)]
struct RebuildNotes {
    deleted_sheets: DeletedSheetText,
    /// Charts the model holds that the rebuild could not write.
    unwritten_charts: Vec<super::xlsx_chart::UnwrittenChart>,
}

impl RebuildNotes {
    fn note(&self) -> String {
        format!(
            "{}{}",
            self.deleted_sheets.note(),
            super::xlsx_chart::unwritten_charts_note(&self.unwritten_charts)
        )
    }
}

/// Model text the rebuild wrote for a deleted sheet (see `deleted_sheets`).
#[derive(Debug, Default)]
struct DeletedSheetText {
    /// Cells (`Sheet!A1`) whose formulas now read `#REF!`.
    broken_cells: Vec<String>,
    /// Defined names whose definitions now read `#REF!`.
    broken_names: Vec<String>,
    /// Cells and names written as they are although they name a deleted
    /// sheet: a later sheet holds its name, or a 3D span ends on it.
    kept: Vec<String>,
}

impl DeletedSheetText {
    /// Write `formula` of `subject` (a cell or a name) through `deleted`.
    fn rewrite(
        &mut self,
        deleted: &super::deleted_sheets::DeletedSheets,
        subject: String,
        formula: &str,
        is_name: bool,
    ) -> Option<String> {
        let rewrite = deleted.rewrite(formula);
        if !rewrite.kept.is_empty() || !rewrite.reused.is_empty() {
            self.kept.push(subject.clone());
        }
        if rewrite.formula.is_some() {
            if is_name {
                self.broken_names.push(subject);
            } else {
                self.broken_cells.push(subject);
            }
        }
        rewrite.formula
    }

    /// The rebuild message's sentence on it; empty when there is none.
    fn note(&self) -> String {
        let mut note = String::new();
        let broken: Vec<String> = [
            ("cell", &self.broken_cells),
            ("defined name", &self.broken_names),
        ]
        .into_iter()
        .filter(|(_, items)| !items.is_empty())
        .map(|(noun, items)| counted(noun, items))
        .collect();
        if !broken.is_empty() {
            note.push_str(&format!(
                " References to deleted sheets now read #REF!, as Excel writes them, in {}.",
                broken.join(" and ")
            ));
        }
        if !self.kept.is_empty() {
            note.push_str(&format!(
                " Left {} as written though each names a deleted sheet: a later sheet \
                 holds its name, or a 3D reference ends on it. Check them in Excel.",
                counted("formula", &self.kept)
            ));
        }
        note
    }
}

/// "2 cells (A, B)", or the first few and how many more.
fn counted(noun: &str, items: &[String]) -> String {
    let plural = if items.len() == 1 { "" } else { "s" };
    let named = items[..items.len().min(NAMED_ITEMS)].join(", ");
    let more = items.len().saturating_sub(NAMED_ITEMS);
    let more = if more == 0 {
        String::new()
    } else {
        format!(", and {more} more")
    };
    format!("{} {noun}{plural} ({named}{more})", items.len())
}

/// The rebuilt-workbook writer body, pointed at the export's temp file.
fn write_model_xlsx_rebuilt_to(
    path: &Path,
    model_id: &str,
    snapshot_id: Option<&str>,
    context: &SpreadsheetOperationContext,
) -> Result<RebuildNotes, String> {
    context
        .report(
            SpreadsheetOperationPhase::Exporting,
            None,
            None,
            "Reading workbook state for export",
        )
        .map_err(|error| error.to_string())?;
    let record = spreadsheet_model::get_model_record(model_id)
        .map_err(|error| format!("Could not open spreadsheet model for export: {error}"))?;
    let sheet_names = spreadsheet_model::model_sheet_names(model_id)
        .map_err(|error| format!("Could not read spreadsheet sheets for export: {error}"))?;
    let sheet_count = sheet_names.len();
    let deleted = super::deleted_sheets::DeletedSheets::new(
        &spreadsheet_model::ledger_operation_batches(model_id)
            .map_err(|error| format!("Could not read the edit history for export: {error}"))?,
        sheet_names.iter().map(String::as_str),
    );
    let mut deleted_text = DeletedSheetText::default();
    let mut spelling = crate::calc::ExcelFormulaSpelling::new(sheet_names.clone());
    let mut sheet_name = String::new();
    let mut workbook = Workbook::new();
    let header_format = Format::new()
        .set_bold()
        .set_font_color(Color::RGB(0xD9E3F7))
        .set_background_color(Color::RGB(0x1D2A44));

    let mut cells_written = 0u64;
    let mut last_used_columns: Vec<u16> = Vec::new();
    let mut sheet_index = 0usize;
    // Zero-based worksheet index of the first VISIBLE sheet, claimed as the
    // active tab below. See the activation comment for why the default is
    // not safe once any sheet can be hidden.
    let mut first_visible_sheet: Option<usize> = None;
    let mut rebuilt_sheets: BTreeMap<String, RebuiltSheetState> = BTreeMap::new();
    spreadsheet_model::stream_model_for_export(model_id, |event| {
        use spreadsheet_model::SpreadsheetModelExportEvent;
        match event {
            SpreadsheetModelExportEvent::Sheet(sheet) => {
                last_used_columns.push(0);
                sheet_index += 1;
                sheet_name.clone_from(&sheet.name);
                context.report(
                    SpreadsheetOperationPhase::Exporting,
                    Some(cells_written),
                    None,
                    format!("Writing sheet '{}'", sheet.name),
                )?;
                let worksheet = workbook.add_worksheet();
                worksheet.set_name(safe_worksheet_name(&sheet.name))?;
                match sheet.visibility {
                    SheetVisibility::Hidden => {
                        worksheet.set_hidden(true);
                    }
                    SheetVisibility::VeryHidden => {
                        // `veryHidden` is not "hidden, only more so": Excel
                        // offers no way to unhide it from the UI at all
                        // (VBA only). Writing it back as plain `hidden`
                        // would put a sheet the author deliberately locked
                        // away one right-click from view, so the rebuild
                        // path keeps the stronger state the source
                        // declared. The retained-package (surgery) path
                        // preserves the attribute verbatim.
                        worksheet.set_very_hidden(true);
                    }
                    SheetVisibility::Visible => {
                        first_visible_sheet.get_or_insert(sheet_index - 1);
                    }
                }
                if let Some(color) = sheet.tab_color.as_deref() {
                    worksheet.set_tab_color(color);
                }
                if sheet.frozen_rows > 0 || sheet.frozen_columns > 0 {
                    worksheet
                        .set_freeze_panes(sheet.frozen_rows as u32, sheet.frozen_columns as u16)?;
                }
                for (column, width_px) in sheet.column_widths {
                    worksheet.set_column_width(
                        column.saturating_sub(1) as u16,
                        ((width_px - 5.0) / 7.0).max(0.1),
                    )?;
                }
                for (row, height_px) in sheet.row_heights {
                    let points = crate::sheet_core::row_height_to_points(height_px);
                    worksheet.set_row_height(row.saturating_sub(1), points)?;
                    // The writer rounds through whole pixels. Retain the engine's
                    // exact dimension in the same authoritative-state pass as values.
                    if points > 0.0 {
                        rebuilt_sheets
                            .entry(format!("xl/worksheets/sheet{sheet_index}.xml"))
                            .or_default()
                            .row_heights
                            .insert(row, points);
                    }
                }
            }
            SpreadsheetModelExportEvent::Cell(mut cell) => {
                if let Some(column) = last_used_columns.last_mut() {
                    *column = (*column).max(cell.column);
                }
                cells_written += 1;
                // An engine parse failure exports as its literal text.
                let parse_failure = cell.value_type.as_deref() == Some("e")
                    && cell.display_value.trim() == "#ERROR!";
                if let (Some(formula), false) = (cell.formula.as_deref(), parse_failure) {
                    let cell_ref = format!(
                        "{}{}",
                        crate::sheet_core::a1::column_label_zero_based(cell.column as usize),
                        cell.row + 1
                    );
                    let subject = format!("{sheet_name}!{cell_ref}");
                    if let Some(broken) = deleted_text.rewrite(&deleted, subject, formula, false) {
                        cell.formula = Some(broken);
                    }
                    // A package spells formulas its own way.
                    cell.formula = cell.formula.take().map(|formula| {
                        let file = spelling.file_formula(
                            &sheet_name,
                            cell.row as i32 + 1,
                            i32::from(cell.column) + 1,
                            &formula,
                        );
                        if file.needs_array_evaluation && cell.array_range.is_none() {
                            cell.array_range = Some(cell_ref);
                        }
                        format!("={}", file.text)
                    });
                }
                if cells_written.is_multiple_of(1_024) {
                    context.checkpoint()?;
                }
                let worksheet = workbook
                    .worksheets_mut()
                    .last_mut()
                    .ok_or("Export cell arrived before its sheet")?;
                // The writer guesses formula cache types from spelling and
                // writes string constants as text. Preserve the authoritative
                // kind for text formula results and true error constants.
                let typed_string = match cell.value_json.as_ref() {
                    Some(Value::String(text))
                        if cell.value_type.as_deref() == Some("e")
                            && crate::calc::is_excel_error_literal(text) =>
                    {
                        Some(("e", text.as_str()))
                    }
                    Some(Value::String(text))
                        if cell.formula.is_some()
                            && cell.value_type.as_deref() != Some("e")
                            && (text.is_empty()
                                || text.parse::<f64>().is_ok()
                                || matches!(text.as_str(), "TRUE" | "FALSE")
                                || crate::calc::is_excel_error_literal(text)) =>
                    {
                        Some(("str", text.as_str()))
                    }
                    _ if cell.formula.is_some()
                        && cell.value_type.as_deref() != Some("e")
                        && crate::calc::is_excel_error_literal(&cell.display_value) =>
                    {
                        Some(("str", cell.display_value.as_str()))
                    }
                    None | Some(Value::Null)
                        if cell.formula.is_some() && cell.display_value.is_empty() =>
                    {
                        Some(("str", ""))
                    }
                    _ => None,
                };
                if let Some((kind, text)) = typed_string {
                    let reference = format!(
                        "{}{}",
                        crate::sheet_core::a1::column_label_zero_based(cell.column as usize),
                        cell.row + 1
                    );
                    rebuilt_sheets
                        .entry(format!("xl/worksheets/sheet{sheet_index}.xml"))
                        .or_default()
                        .typed_values
                        .insert(reference, (kind.to_string(), text.to_string()));
                }
                write_streamed_export_cell(worksheet, cell)?;
            }
            SpreadsheetModelExportEvent::Note { cell_ref, comments } => {
                let (column, row) = parse_cell_ref(&cell_ref)
                    .ok_or_else(|| format!("Invalid comment address {cell_ref}"))?;
                let row = u32::try_from(row - 1)
                    .map_err(|_| format!("Comment {cell_ref} exceeds the XLSX row limit"))?;
                let column = u16::try_from(column - 1)
                    .map_err(|_| format!("Comment {cell_ref} exceeds the XLSX column limit"))?;
                let (author, body) =
                    crate::storage::spreadsheet_model::merge_note_comments(comments);
                workbook
                    .worksheets_mut()
                    .last_mut()
                    .ok_or("Export note arrived before its sheet")?
                    .insert_note(row, column, &Note::new(body).set_author(author))?;
            }
        }
        Ok(())
    })
    .map_err(|error| format!("Could not stream spreadsheet model for export: {error}"))?;

    let unwritten_charts = write_model_charts(&mut workbook, model_id)?;
    if record.source_hash.is_none()
        && spreadsheet_model::list_model_charts(model_id)
            .map_err(|error| error.to_string())?
            .is_empty()
    {
        // Newly authored compact label/value sheets should not print their
        // values on a separate horizontal page. Do not rescale wide models
        // or overwrite an imported author's print layout. Height is unlimited.
        for (sheet, column) in workbook.worksheets_mut().iter_mut().zip(last_used_columns) {
            if column <= 1 {
                sheet.set_print_fit_to_pages(1, 0);
            }
        }
    }
    write_model_defined_names(&mut workbook, model_id, &deleted, &mut deleted_text)?;
    write_model_sources_sheet(&mut workbook, model_id)?;
    write_model_metadata_sheet(
        &mut workbook,
        snapshot_id,
        &record,
        sheet_count,
        &header_format,
    )?;
    // Claim the active tab explicitly. rust_xlsxwriter defaults it to
    // worksheet 0 when nothing is marked active, and `set_active(true)`
    // UN-HIDES its target ("Activated worksheets must also be selected and
    // cannot be hidden"). A workbook whose first sheet is hidden — legal,
    // and common for config sheets — would otherwise have that sheet
    // silently published by the save itself, undoing the visibility the
    // sheets table just restored.
    //
    // If nothing is visible, leave the default alone: no valid source
    // workbook is all-hidden, and a file Excel refuses to open would be
    // worse than one un-hidden sheet.
    if let Some(index) = first_visible_sheet {
        if let Some(worksheet) = workbook.worksheets_mut().get_mut(index) {
            worksheet.set_active(true);
        }
    }
    context.checkpoint().map_err(|error| error.to_string())?;
    workbook
        .save(path)
        .map_err(|error| format!("Failed to save {}: {error}", path.display()))?;
    super::xlsx_chart::patch_generated_value_only_data_labels(path)?;
    preserve_rebuilt_state(path, rebuilt_sheets)?;
    context.checkpoint().map_err(|error| error.to_string())?;
    let manifest = spreadsheet_model::build_export_manifest(model_id, snapshot_id)
        .map_err(|error| format!("Could not build spreadsheet model manifest: {error}"))?;
    super::xlsx_manifest::embed_xlsx_manifest(path, &manifest)
        .map_err(|error| format!("Could not embed spreadsheet model manifest: {error}"))?;
    super::xlsx_manifest::verify_exported_package(path)?;
    verify_model_number_formats(path, model_id)?;
    Ok(RebuildNotes {
        deleted_sheets: deleted_text,
        unwritten_charts,
    })
}

#[derive(Default)]
struct RebuiltSheetState {
    typed_values: BTreeMap<String, (String, String)>,
    row_heights: BTreeMap<u32, f64>,
}

/// Preserve authoritative types and dimensions on newly built sheets where
/// the writer otherwise guesses types or rounds dimensions through pixels.
fn preserve_rebuilt_state(
    path: &Path,
    overrides: BTreeMap<String, RebuiltSheetState>,
) -> Result<(), String> {
    use quick_xml::events::{BytesText, Event};
    if overrides.is_empty() {
        return Ok(());
    }
    let mut archive =
        zip::ZipArchive::new(std::fs::File::open(path).map_err(|error| error.to_string())?)
            .map_err(|error| error.to_string())?;
    let mut replacements = BTreeMap::new();
    for (part, state) in overrides {
        let values = state.typed_values;
        let mut remaining_heights = state.row_heights;
        let xml = crate::ooxml::zip_text_optional(&mut archive, &part)?
            .ok_or_else(|| format!("Formula cache sheet is missing: {part}"))?;
        let mut reader = quick_xml::Reader::from_str(&xml);
        let mut writer = quick_xml::Writer::new(Vec::new());
        let mut current: Option<&(String, String)> = None;
        let mut in_value = false;
        let mut corrected = 0;
        loop {
            let event = reader.read_event().map_err(|error| error.to_string())?;
            match event {
                Event::Start(ref element) | Event::Empty(ref element)
                    if element.name().as_ref() == b"row" =>
                {
                    let attrs = element
                        .attributes()
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|error| error.to_string())?;
                    let row = attrs
                        .iter()
                        .find(|attr| attr.key.as_ref() == b"r")
                        .and_then(|attr| std::str::from_utf8(&attr.value).ok())
                        .and_then(|value| value.parse::<u32>().ok());
                    if let Some(height) = row.and_then(|row| remaining_heights.remove(&row)) {
                        let mut corrected = element.to_owned();
                        corrected.clear_attributes();
                        for attr in attrs
                            .into_iter()
                            .filter(|attr| !matches!(attr.key.as_ref(), b"ht" | b"customHeight"))
                        {
                            corrected.push_attribute(attr);
                        }
                        let height = height.to_string();
                        corrected.push_attribute(("ht", height.as_str()));
                        corrected.push_attribute(("customHeight", "1"));
                        if matches!(event, Event::Empty(_)) {
                            writer.write_event(Event::Empty(corrected))
                        } else {
                            writer.write_event(Event::Start(corrected))
                        }
                    } else {
                        writer.write_event(event)
                    }
                }
                Event::Start(element) if element.name().as_ref() == b"c" => {
                    let attrs = element
                        .attributes()
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|error| error.to_string())?;
                    current = attrs
                        .iter()
                        .find(|attr| attr.key.as_ref() == b"r")
                        .and_then(|attr| std::str::from_utf8(&attr.value).ok())
                        .and_then(|reference| values.get(reference));
                    if let Some((kind, _)) = current {
                        let mut cell = element.to_owned();
                        cell.clear_attributes();
                        for attr in attrs.into_iter().filter(|attr| attr.key.as_ref() != b"t") {
                            cell.push_attribute(attr);
                        }
                        cell.push_attribute(("t", kind.as_str()));
                        writer.write_event(Event::Start(cell))
                    } else {
                        writer.write_event(Event::Start(element))
                    }
                }
                Event::Start(element) if element.name().as_ref() == b"v" => {
                    in_value = true;
                    writer.write_event(Event::Start(element))
                }
                // The cached value is replaced whole, references included.
                Event::Text(_) | Event::GeneralRef(_) if in_value && current.is_some() => Ok(()),
                Event::End(element) if element.name().as_ref() == b"v" => {
                    if let Some((_, text)) = current {
                        writer
                            .write_event(Event::Text(BytesText::new(text)))
                            .map_err(|error| error.to_string())?;
                        corrected += 1;
                    }
                    in_value = false;
                    writer.write_event(Event::End(element))
                }
                Event::End(element) if element.name().as_ref() == b"c" => {
                    current = None;
                    writer.write_event(Event::End(element))
                }
                Event::Eof => break,
                other => writer.write_event(other),
            }
            .map_err(|error| error.to_string())?;
        }
        if !remaining_heights.is_empty() {
            return Err(format!("Could not preserve every row height in {part}"));
        }
        if corrected != values.len() {
            return Err(format!(
                "Could not preserve every typed string/error value in {part}"
            ));
        }
        replacements.insert(part, writer.into_inner());
    }
    drop(archive);
    crate::ooxml::rewrite_zip_with_replacements(path, path, replacements)
}

fn write_streamed_export_cell(
    worksheet: &mut rust_xlsxwriter::Worksheet,
    cell: spreadsheet_model::SpreadsheetModelExportCell,
) -> Result<(), rust_xlsxwriter::XlsxError> {
    let mut format = cell.style.as_ref().map(style_export_format);
    if let Some(number_format) = cell.number_format.as_deref() {
        format = Some(format.unwrap_or_default().set_num_format(number_format));
    }
    if let Some(formula) = cell.formula.as_deref() {
        let excel_formula = if formula.trim_start().starts_with('=') {
            formula.trim().to_string()
        } else {
            format!("={}", formula.trim())
        };
        if cell.value_type.as_deref() == Some("e") && cell.display_value.trim() == "#ERROR!" {
            return write_rebuilt_string(worksheet, cell.row, cell.column, &excel_formula, &format);
        }
        let cached = match cell.value_json.as_ref() {
            Some(Value::Number(number)) => {
                Formula::new(&excel_formula).set_result(number.to_string())
            }
            Some(Value::Bool(boolean)) => {
                Formula::new(&excel_formula).set_result(if *boolean { "TRUE" } else { "FALSE" })
            }
            Some(Value::String(text)) => Formula::new(&excel_formula).set_result(text),
            _ if cell.display_value.is_empty() => Formula::new(&excel_formula).set_result(""),
            _ => formula_with_cached_result(&excel_formula, &cell.display_value),
        };
        // A formula that fills other cells is an array formula over them.
        // Its filled cells follow as ordinary cells carrying its results.
        let filled_to = cell
            .array_range
            .as_deref()
            .and_then(crate::spreadsheet::a1::parse_a1_range)
            .and_then(|(_, (last_column, last_row))| {
                let last_row = u32::try_from(last_row.checked_sub(1)?).ok()?;
                let last_column = u16::try_from(last_column.checked_sub(1)?).ok()?;
                Some((last_row, last_column))
            });
        return match (filled_to, &format) {
            (Some((last_row, last_column)), Some(format)) => worksheet
                .write_array_formula_with_format(
                    cell.row,
                    cell.column,
                    last_row,
                    last_column,
                    cached,
                    format,
                )
                .map(|_| ()),
            (Some((last_row, last_column)), None) => worksheet
                .write_array_formula(cell.row, cell.column, last_row, last_column, cached)
                .map(|_| ()),
            (None, Some(format)) => worksheet
                .write_formula_with_format(cell.row, cell.column, cached, format)
                .map(|_| ()),
            (None, None) => worksheet
                .write_formula(cell.row, cell.column, cached)
                .map(|_| ()),
        };
    }
    if cell.display_value.is_empty() {
        if let Some(format) = format.as_ref() {
            return worksheet
                .write_blank(cell.row, cell.column, format)
                .map(|_| ());
        }
    }
    match cell.value_json.as_ref() {
        Some(Value::Number(number)) => {
            let number = number.as_f64().unwrap_or_default();
            return match &format {
                Some(format) => worksheet
                    .write_number_with_format(cell.row, cell.column, number, format)
                    .map(|_| ()),
                None => worksheet
                    .write_number(cell.row, cell.column, number)
                    .map(|_| ()),
            };
        }
        Some(Value::Bool(boolean)) => {
            return match &format {
                Some(format) => worksheet
                    .write_boolean_with_format(cell.row, cell.column, *boolean, format)
                    .map(|_| ()),
                None => worksheet
                    .write_boolean(cell.row, cell.column, *boolean)
                    .map(|_| ()),
            };
        }
        Some(Value::String(value)) => {
            return write_rebuilt_string(worksheet, cell.row, cell.column, value, &format);
        }
        Some(Value::Null | Value::Array(_) | Value::Object(_)) => {}
        None => {
            // Legacy projections may not have a typed scalar. Preserve the
            // old numeric inference only for those rows.
            if let Some(number) = value_as_number(&Value::String(cell.display_value.clone())) {
                return match &format {
                    Some(format) => worksheet
                        .write_number_with_format(cell.row, cell.column, number, format)
                        .map(|_| ()),
                    None => worksheet
                        .write_number(cell.row, cell.column, number)
                        .map(|_| ()),
                };
            }
        }
    }
    write_rebuilt_string(
        worksheet,
        cell.row,
        cell.column,
        &cell.display_value,
        &format,
    )
}

/// Re-open the just-written package and prove that every model-authored
/// format survived the serialization boundary before the temp file can be
/// committed over the user's target.
fn verify_model_number_formats(path: &Path, model_id: &str) -> Result<(), String> {
    let expected = spreadsheet_model::model_number_format_ranges(model_id)
        .map_err(|error| format!("Could not read authored number formats: {error}"))?;
    if expected.is_empty() {
        return Ok(());
    }
    let actual = super::read_xlsx_number_format_maps(path)?;
    let check = crate::sheet_core::format_ranges::check_number_format_ranges(&expected, &actual);
    if check.mismatches.is_empty() {
        return Ok(());
    }
    let listed: Vec<String> = check
        .mismatches
        .iter()
        .map(|mismatch| {
            format!(
                "{}!{} expected {:?}, found {}",
                mismatch.sheet,
                mismatch.cell_ref,
                mismatch.expected,
                mismatch
                    .actual
                    .as_ref()
                    .map(|value| format!("{value:?}"))
                    .unwrap_or_else(|| "no authored format".to_string())
            )
        })
        .collect();
    Err(format!(
        "Exported workbook lost or changed {}{} authored number format(s): {}",
        if check.truncated { "at least " } else { "" },
        listed.len(),
        listed.join("; ")
    ))
}

/// One string write, with or without a style format.
fn write_rebuilt_string(
    worksheet: &mut rust_xlsxwriter::Worksheet,
    row: u32,
    col: u16,
    value: &str,
    format: &Option<Format>,
) -> Result<(), rust_xlsxwriter::XlsxError> {
    match format {
        Some(format) => worksheet
            .write_string_with_format(row, col, value, format)
            .map(|_| ()),
        None => worksheet.write_string(row, col, value).map(|_| ()),
    }
}

/// rust_xlsxwriter Format for a model cell style: bold, font color, solid
/// background fill, per-edge borders, and alignment. Colors that fail to
/// parse style nothing and unknown border styles fall back to thin
/// (lenient like the projection write; the strict gate ran before the
/// ledger append).
fn style_export_format(style: &crate::spreadsheet::ops::SpreadsheetCellStyle) -> Format {
    let mut format = Format::new();
    if style.bold == Some(true) {
        format = format.set_bold();
    }
    if style.italic == Some(true) {
        format = format.set_italic();
    }
    if style.underline == Some(true) {
        format = format.set_underline(FormatUnderline::Single);
    }
    if let Some(value) = style.font_color.as_deref().and_then(hex_color_u32) {
        format = format.set_font_color(Color::RGB(value));
    }
    if let Some(value) = style.fill_color.as_deref().and_then(hex_color_u32) {
        format = format.set_background_color(Color::RGB(value));
    }
    if let Some(borders) = &style.borders {
        let line = |edge: &crate::spreadsheet::ops::SpreadsheetBorderEdge| match edge.style.as_str()
        {
            "medium" => FormatBorder::Medium,
            "thick" => FormatBorder::Thick,
            "double" => FormatBorder::Double,
            _ => FormatBorder::Thin,
        };
        let color = |edge: &crate::spreadsheet::ops::SpreadsheetBorderEdge| {
            hex_color_u32(&edge.color).map(Color::RGB)
        };
        if let Some(edge) = &borders.top {
            format = format.set_border_top(line(edge));
            if let Some(color) = color(edge) {
                format = format.set_border_top_color(color);
            }
        }
        if let Some(edge) = &borders.right {
            format = format.set_border_right(line(edge));
            if let Some(color) = color(edge) {
                format = format.set_border_right_color(color);
            }
        }
        if let Some(edge) = &borders.bottom {
            format = format.set_border_bottom(line(edge));
            if let Some(color) = color(edge) {
                format = format.set_border_bottom_color(color);
            }
        }
        if let Some(edge) = &borders.left {
            format = format.set_border_left(line(edge));
            if let Some(color) = color(edge) {
                format = format.set_border_left_color(color);
            }
        }
    }
    if let Some(align) = style.align_h.as_deref() {
        format = format.set_align(match align {
            "left" => FormatAlign::Left,
            "right" => FormatAlign::Right,
            _ => FormatAlign::Center,
        });
    }
    if let Some(align) = style.align_v.as_deref() {
        format = format.set_align(match align {
            "top" => FormatAlign::Top,
            "bottom" => FormatAlign::Bottom,
            _ => FormatAlign::VerticalCenter,
        });
    }
    format
}

/// `0xRRGGBB` for a `#RRGGBB` string; `None` when malformed.
fn hex_color_u32(color: &str) -> Option<u32> {
    let hex = color.trim().strip_prefix('#')?;
    if hex.len() != 6 {
        return None;
    }
    u32::from_str_radix(hex, 16).ok()
}

/// Insert the model's charts at their anchors. A chart that fails to map
/// (bad range, unmappable spec, a reference or anchor pointing at a sheet
/// the workbook does not hold) is skipped and returned for the message
/// instead of failing the whole export — the rebuild is already the
/// last-resort path, so one bad chart must never leave the model
/// unexportable.
fn write_model_charts(
    workbook: &mut Workbook,
    model_id: &str,
) -> Result<Vec<super::xlsx_chart::UnwrittenChart>, String> {
    let charts = spreadsheet_model::list_model_charts(model_id)
        .map_err(|error| format!("Could not read spreadsheet model charts: {error}"))?;
    let mut unwritten = Vec::new();
    if charts.is_empty() {
        return Ok(unwritten);
    }
    let sheet_names: Vec<String> = workbook
        .worksheets()
        .iter()
        .map(|worksheet| worksheet.name())
        .collect();
    for chart in charts {
        if let Err(error) = insert_model_chart(workbook, &sheet_names, &chart) {
            tracing::warn!(
                "Skipping chart {} in rebuilt export of {model_id}: {error}",
                chart.id
            );
            unwritten.push(super::xlsx_chart::UnwrittenChart {
                sheet: chart.sheet_name.clone(),
                anchor: chart.anchor_cell.clone(),
                kept_as_imported: false,
                reason: error,
            });
        }
    }
    Ok(unwritten)
}

/// The model's defined names, so a rebuilt `=SUM(Rev)` still finds `Rev`.
/// A sheet-scoped name follows its sheet's rebuilt name, and a definition
/// naming a deleted sheet is written as the cells' formulas are. The writer
/// has no hidden flag, so a hidden name comes back visible.
fn write_model_defined_names(
    workbook: &mut Workbook,
    model_id: &str,
    deleted: &super::deleted_sheets::DeletedSheets,
    deleted_text: &mut DeletedSheetText,
) -> Result<(), String> {
    let names = spreadsheet_model::model_named_ranges(model_id)
        .map_err(|error| format!("Could not read defined names for export: {error}"))?;
    for mut name in names.into_iter().filter(|name| !name.name.is_empty()) {
        if let Some(broken) =
            deleted_text.rewrite(deleted, name.name.clone(), &name.range_ref, true)
        {
            name.range_ref = broken;
        }
        let qualified = match &name.scope_sheet_name {
            Some(sheet) => format!(
                "'{}'!{}",
                safe_worksheet_name(sheet).replace('\'', "''"),
                name.name
            ),
            None => name.name.clone(),
        };
        // The writer refuses only names Excel refuses, which no workbook
        // Excel saved can hold.
        if let Err(error) = workbook.define_name(qualified, &name.range_ref) {
            tracing::warn!(
                target: "spreadsheet",
                "rebuilt export of {model_id} left out defined name {}: {error}",
                name.name
            );
        }
    }
    Ok(())
}

/// One chart insert. Any error here means "skip this chart", never "fail
/// the export": a range naming a sheet the workbook lacks would otherwise
/// fail at SAVE time (the writer resolves range caches then), taking every
/// other sheet and chart down with it.
fn insert_model_chart(
    workbook: &mut Workbook,
    sheet_names: &[String],
    chart: &crate::spreadsheet::ops::SpreadsheetChartState,
) -> Result<(), String> {
    super::xlsx_chart::validate_spec_sheets(&chart.spec, sheet_names)?;
    let (col, row) = parse_cell_ref(&chart.anchor_cell)
        .ok_or_else(|| format!("bad anchor {}", chart.anchor_cell))?;
    let worksheet = workbook
        .worksheet_from_name(&safe_worksheet_name(&chart.sheet_name))
        .map_err(|error| format!("chart sheet '{}' missing: {error}", chart.sheet_name))?;
    if chart.spec.placement == Some(SpreadsheetChartPlacement::Cell) {
        let sparkline = super::xlsx_chart::xlsx_sparkline_from_spec(&chart.spec)?;
        worksheet
            .add_sparkline((row - 1) as u32, (col - 1) as u16, &sparkline)
            .map_err(|error| format!("sparkline insert failed: {error}"))?;
    } else {
        let mapped =
            super::xlsx_chart::xlsx_chart_from_spec(&chart.spec, chart.width_px, chart.height_px)?;
        worksheet
            .insert_chart((row - 1) as u32, (col - 1) as u16, &mapped)
            .map_err(|error| format!("chart insert failed: {error}"))?;
    }
    Ok(())
}

fn write_model_sources_sheet(workbook: &mut Workbook, model_id: &str) -> Result<(), String> {
    let sheet = workbook.add_worksheet();
    sheet
        .set_name("GlassWork Sources")
        .map_err(|error| format!("Failed to name sources sheet: {error}"))?
        .set_hidden(true);
    let headers = [
        "Source ID",
        "Title",
        "URI",
        "Type",
        "Excerpt",
        "Retrieved At",
    ];
    for (col, header) in headers.iter().enumerate() {
        sheet
            .write_string(0, col as u16, *header)
            .map_err(|error| format!("Failed to write source header: {error}"))?;
    }
    let result = spreadsheet_model::query_model(
        model_id,
        "SELECT id, title, uri, source_type, excerpt, retrieved_at FROM sources ORDER BY created_at",
        5000,
    )
    .map_err(|error| format!("Could not query spreadsheet model sources: {error}"))?;
    for (row_index, row) in result.rows.iter().enumerate() {
        for (col_index, value) in row.iter().enumerate() {
            sheet
                .write_string(
                    (row_index + 1) as u32,
                    col_index as u16,
                    value_as_display_string(value),
                )
                .map_err(|error| format!("Failed to write source metadata: {error}"))?;
        }
    }
    Ok(())
}

fn write_model_metadata_sheet(
    workbook: &mut Workbook,
    snapshot_id: Option<&str>,
    record: &SpreadsheetModelRecord,
    sheet_count: usize,
    header_format: &Format,
) -> Result<(), String> {
    let sheet = workbook.add_worksheet();
    sheet
        .set_name("GlassWork Model Metadata")
        .map_err(|error| format!("Failed to name model metadata sheet: {error}"))?
        .set_hidden(true);
    for (col, header) in ["Key", "Value"].iter().enumerate() {
        sheet
            .write_string_with_format(0, col as u16, *header, header_format)
            .map_err(|error| format!("Failed to write metadata header: {error}"))?;
    }
    let rows = [
        ("modelId", record.model_id.clone()),
        (
            "snapshotId",
            snapshot_id
                .map(str::to_string)
                .or_else(|| record.active_snapshot_id.clone())
                .unwrap_or_default(),
        ),
        ("exportedAt", Utc::now().to_rfc3339()),
        ("sheetCount", sheet_count.to_string()),
    ];
    for (row_index, (key, value)) in rows.iter().enumerate() {
        let row = (row_index + 1) as u32;
        sheet
            .write_string(row, 0, *key)
            .map_err(|error| format!("Failed to write metadata key: {error}"))?;
        sheet
            .write_string(row, 1, value)
            .map_err(|error| format!("Failed to write metadata value: {error}"))?;
    }
    let diagnostics = spreadsheet_model::query_model(
        &record.model_id,
        "SELECT diagnostic_kind, severity, COALESCE(sheet_id, ''), COALESCE(cell_ref, ''), message FROM diagnostics ORDER BY created_at",
        5000,
    )
    .map_err(|error| format!("Could not query model diagnostics: {error}"))?;
    let start_row = rows.len() as u32 + 3;
    for (col, header) in ["Diagnostic", "Severity", "Sheet", "Cell", "Message"]
        .iter()
        .enumerate()
    {
        sheet
            .write_string_with_format(start_row, col as u16, *header, header_format)
            .map_err(|error| format!("Failed to write diagnostic header: {error}"))?;
    }
    for (row_index, row) in diagnostics.rows.iter().enumerate() {
        for (col_index, value) in row.iter().enumerate() {
            sheet
                .write_string(
                    start_row + row_index as u32 + 1,
                    col_index as u16,
                    value_as_display_string(value),
                )
                .map_err(|error| format!("Failed to write diagnostic metadata: {error}"))?;
        }
    }
    Ok(())
}

pub(crate) fn safe_worksheet_name(name: &str) -> String {
    let mut output = name
        .chars()
        .map(|ch| match ch {
            ':' | '\\' | '/' | '?' | '*' | '[' | ']' => '_',
            other => other,
        })
        .collect::<String>();
    if output.trim().is_empty() {
        output = "Sheet".to_string();
    }
    output.chars().take(31).collect()
}

/// Attach the app-computed display value as the formula's cached result so
/// Excel and other readers never see the writer default of `0`. Numeric
/// displays cache as numbers; Excel error literals (`#DIV/0!`, `#REF!`, ...)
/// cache as typed errors; anything else caches as a string. Excel recalcs on
/// load regardless (`fullCalcOnLoad`).
pub(crate) fn formula_with_cached_result(excel_formula: &str, display: &str) -> Formula {
    let formula = Formula::new(excel_formula);
    let display = display.trim();
    if display.is_empty() {
        return formula;
    }
    match value_as_number(&Value::String(display.to_string())) {
        Some(number) => formula.set_result(number.to_string()),
        None => formula.set_result(display),
    }
}

pub(crate) fn value_as_number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => {
            let trimmed = text.trim();
            let is_percent = trimmed.ends_with('%');
            let number_text = trimmed.trim_end_matches('%').replace([',', '$'], "");
            number_text
                .parse::<f64>()
                .ok()
                .map(|number| if is_percent { number / 100.0 } else { number })
        }
        _ => None,
    }
}

pub(crate) fn value_as_display_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        _ => value.to_string(),
    }
}

pub(crate) fn safe_filename(input: &str, fallback: &str) -> String {
    let mut output = String::new();
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            output.push(ch.to_ascii_lowercase());
        } else if ch.is_whitespace() || ch == '.' {
            output.push('-');
        }
    }
    while output.contains("--") {
        output = output.replace("--", "-");
    }
    let trimmed = output.trim_matches('-');
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.chars().take(80).collect()
    }
}

#[cfg(test)]
#[path = "export_fidelity_tests.rs"]
mod export_fidelity_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires LibreOffice, PDFium and GLASSWORK_PRINT_TEST_OUTPUT for visual review"]
    fn installed_libreoffice_keeps_cover_labels_and_values_on_one_page() {
        let output_root = PathBuf::from(std::env::var_os("GLASSWORK_PRINT_TEST_OUTPUT").unwrap());
        std::fs::create_dir_all(&output_root).unwrap();
        // Preserve each review artifact without colliding with a previous
        // run's output (which correctly belongs to a different model).
        let output = tempfile::Builder::new()
            .prefix("cover-")
            .tempdir_in(output_root)
            .unwrap()
            .keep();
        let dir = tempfile::tempdir().unwrap();
        let model = model_with_sheets(
            dir.path(),
            None,
            vec![SpreadsheetModelSheetInput {
                name: "Cover".into(),
                rows: vec![
                    vec!["Hypothetical LBO".into(), "Illustrative assumptions".into()],
                    vec!["Entry enterprise value / EBITDA".into(), "".into()],
                    vec!["Sponsor money multiple".into(), "".into()],
                ],
                formulas: Default::default(),
                number_formats: Default::default(),
                start_row: Some(1),
                start_column: Some(1),
            }],
        );
        apply_operations(
            &model,
            "user",
            vec![
                SpreadsheetModelOperation::SetCells {
                    sheet_name: "Cover".into(),
                    cells: [
                        ("B2", 329.3523643975629, "0.0\"x\""),
                        ("B3", 1.4707094106993894, "0.00\"x\""),
                    ]
                    .into_iter()
                    .map(|(cell, value, format)| SpreadsheetCellEdit {
                        cell_ref: cell.into(),
                        value: Some(serde_json::json!(value)),
                        number_format: Some(
                            crate::spreadsheet::ops::SpreadsheetNumberFormat::Code(format.into()),
                        ),
                        formula: None,
                        cached_value_type: None,
                    })
                    .collect(),
                },
                SpreadsheetModelOperation::SetColumnWidth {
                    sheet_name: "Cover".into(),
                    col: 1,
                    width: 640.0,
                },
                SpreadsheetModelOperation::SetColumnWidth {
                    sheet_name: "Cover".into(),
                    col: 2,
                    width: 420.0,
                },
            ],
        )
        .unwrap();
        let path = output.join("cover.xlsx");
        export_model_xlsx(&model, None, &path, false).unwrap();
        let binary = crate::agent::office_support::office_binary().expect("LibreOffice required");
        let rendered = tokio::runtime::Runtime::new().unwrap().block_on(
            crate::agent::artifact_verify_tool::convert_office_to_pdf(&path, Some(&output), binary),
        );
        assert_eq!(rendered["status"], "rendered", "{rendered}");
        let pdf = crate::glass_pdf::PdfDocument::open(
            std::fs::read(rendered["path"].as_str().unwrap()).unwrap(),
        )
        .unwrap();
        assert_eq!(
            pdf.page_count(),
            1,
            "labels and values must share a printed page"
        );
        let text = pdf.text_layer(1).unwrap().text;
        for expected in [
            "Entry enterprise value",
            "329.4x",
            "Sponsor money multiple",
            "1.47x",
        ] {
            assert!(text.contains(expected), "missing {expected}: {text}");
        }
        std::fs::write(output.join("cover.png"), pdf.render_page(1, 1500).unwrap()).unwrap();
        crate::spreadsheet::evict_session(&model);
        eprintln!("Cover visual review: {}", output.display());
    }

    #[test]
    fn created_label_value_sheets_print_together_without_rescaling_wide_sheets() {
        let dir = tempfile::tempdir().unwrap();
        let sheets = [2, 8]
            .into_iter()
            .enumerate()
            .map(|(i, columns)| SpreadsheetModelSheetInput {
                name: format!("Sheet{i}"),
                rows: vec![vec!["Value".into(); columns]],
                formulas: Default::default(),
                number_formats: Default::default(),
                start_row: Some(1),
                start_column: Some(1),
            })
            .collect();
        let model = model_with_sheets(dir.path(), None, sheets);
        let path = dir.path().join("print.xlsx");
        export_model_xlsx(&model, None, &path, false).unwrap();
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
        let compact = crate::ooxml::zip_text_optional(&mut archive, "xl/worksheets/sheet1.xml")
            .unwrap()
            .unwrap();
        let wide = crate::ooxml::zip_text_optional(&mut archive, "xl/worksheets/sheet2.xml")
            .unwrap()
            .unwrap();
        assert!(compact.contains("fitToPage=\"1\""), "{compact}");
        assert!(compact.contains("fitToHeight=\"0\""), "{compact}");
        assert!(!wide.contains("fitToPage"), "{wide}");
    }
    use crate::spreadsheet::apply_operations;
    use crate::spreadsheet::ops::{
        SpreadsheetCellEdit, SpreadsheetChartKind, SpreadsheetChartSeries, SpreadsheetChartSpec,
        SpreadsheetModelOperation,
    };
    use crate::storage::db::init_with_connection;
    use crate::storage::spreadsheet_model::{
        create_model, get_model_record, open_duckdb, query_model, SpreadsheetModelCreateInput,
        SpreadsheetModelSheetInput, SpreadsheetModelSourceInput,
    };
    use rusqlite::Connection;
    use serde_json::json;
    use std::collections::BTreeMap;

    fn model_with_sheets(
        dir: &Path,
        source_path: Option<String>,
        sheets: Vec<SpreadsheetModelSheetInput>,
    ) -> String {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        create_model(
            &dir.join("duckdb"),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Export model".to_string(),
                source_path,
                format: "xlsx".to_string(),
                sheets,
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap()
        .model_id
    }

    /// Wire a modern (chartEx) chart into a workbook's first drawing the way
    /// Excel does: an `mc:AlternateContent` anchor whose `cx:chart`
    /// relationship targets the part, the drawing relationship, and the
    /// content-type override. Returns the chart part's bytes.
    fn inject_extended_chart(source: &Path) -> Vec<u8> {
        const CHARTEX_NS: &str = "http://schemas.microsoft.com/office/drawing/2014/chartex";
        let part = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><cx:chartSpace xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:cx="{CHARTEX_NS}"><cx:chartData><cx:data id="0"><cx:numDim type="val"><cx:f>A1:A2</cx:f></cx:numDim></cx:data></cx:chartData><cx:chart><cx:plotArea><cx:plotAreaRegion><cx:series layoutId="waterfall" uniqueId="{{00000000-0000-0000-0000-000000000001}}"><cx:dataId val="0"/></cx:series></cx:plotAreaRegion></cx:plotArea></cx:chart></cx:chartSpace>"#
        );
        let anchor = format!(
            r#"<mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"><mc:Choice xmlns:cx1="http://schemas.microsoft.com/office/drawing/2015/9/8/chartex" Requires="cx1"><xdr:twoCellAnchor><xdr:from><xdr:col>20</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>1</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:from><xdr:to><xdr:col>26</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>15</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:to><xdr:graphicFrame macro=""><xdr:nvGraphicFramePr><xdr:cNvPr id="90" name="Waterfall 1"/><xdr:cNvGraphicFramePr/></xdr:nvGraphicFramePr><xdr:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/></xdr:xfrm><a:graphic><a:graphicData uri="{CHARTEX_NS}"><cx:chart xmlns:cx="{CHARTEX_NS}" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" r:id="rIdChartEx1"/></a:graphicData></a:graphic></xdr:graphicFrame><xdr:clientData/></xdr:twoCellAnchor></mc:Choice><mc:Fallback/></mc:AlternateContent>"#
        );
        let (drawing, rels, content_types) = {
            let mut archive = zip::ZipArchive::new(std::fs::File::open(source).unwrap()).unwrap();
            (
                crate::ooxml::zip_text(&mut archive, "xl/drawings/drawing1.xml").unwrap(),
                crate::ooxml::zip_text(&mut archive, "xl/drawings/_rels/drawing1.xml.rels")
                    .unwrap(),
                crate::ooxml::zip_text(&mut archive, "[Content_Types].xml").unwrap(),
            )
        };
        assert!(drawing.contains("</xdr:wsDr>") && rels.contains("</Relationships>"));
        crate::ooxml::rewrite_zip_with_replacements(
            source,
            source,
            BTreeMap::from([
                ("xl/charts/chartEx1.xml".into(), part.clone().into_bytes()),
                (
                    "xl/drawings/drawing1.xml".into(),
                    drawing
                        .replace("</xdr:wsDr>", &format!("{anchor}</xdr:wsDr>"))
                        .into_bytes(),
                ),
                (
                    "xl/drawings/_rels/drawing1.xml.rels".into(),
                    rels.replace(
                        "</Relationships>",
                        "<Relationship Id=\"rIdChartEx1\" Type=\"http://schemas.microsoft.com/office/2014/relationships/chartEx\" Target=\"../charts/chartEx1.xml\"/></Relationships>",
                    )
                    .into_bytes(),
                ),
                (
                    "[Content_Types].xml".into(),
                    content_types
                        .replace(
                            "</Types>",
                            "<Override PartName=\"/xl/charts/chartEx1.xml\" ContentType=\"application/vnd.ms-office.chartex+xml\"/></Types>",
                        )
                        .into_bytes(),
                ),
            ]),
        )
        .unwrap();
        part.into_bytes()
    }

    /// The package wiring an extended chart needs to stay visible.
    fn assert_extended_chart_wired(path: &Path, part: &[u8]) {
        let mut archive = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
        assert_eq!(
            crate::ooxml::zip_text(&mut archive, "xl/charts/chartEx1.xml")
                .unwrap()
                .as_bytes(),
            part
        );
        let drawing = crate::ooxml::zip_text(&mut archive, "xl/drawings/drawing1.xml").unwrap();
        assert!(drawing.contains("r:id=\"rIdChartEx1\""), "{drawing}");
        assert!(drawing.contains("<mc:AlternateContent"), "{drawing}");
        let rels =
            crate::ooxml::zip_text(&mut archive, "xl/drawings/_rels/drawing1.xml.rels").unwrap();
        assert!(rels.contains("Target=\"../charts/chartEx1.xml\""), "{rels}");
        let content_types = crate::ooxml::zip_text(&mut archive, "[Content_Types].xml").unwrap();
        assert!(
            content_types.contains("PartName=\"/xl/charts/chartEx1.xml\""),
            "{content_types}"
        );
    }

    /// A source workbook whose `Model` sheet holds a 2x2 what-if data table
    /// anchored at A3 (result range A3:B4, inputs D2/D3), imported through
    /// the streaming path. Returns the source path and model id.
    fn import_data_table_workbook(dir: &Path) -> (PathBuf, String) {
        let source = dir.join("data-table.xlsx");
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet().set_name("Model").unwrap();
        sheet.write_number(0, 0, 1.0).unwrap();
        sheet.write_number(1, 3, 2.0).unwrap();
        workbook.save(&source).unwrap();
        let xml = {
            let mut archive = zip::ZipArchive::new(std::fs::File::open(&source).unwrap()).unwrap();
            crate::ooxml::zip_text(&mut archive, "xl/worksheets/sheet1.xml")
                .unwrap()
                .replace(
                    "</sheetData>",
                    "<row r=\"3\"><c r=\"A3\"><f t=\"dataTable\" ref=\"A3:B4\" dt2D=\"1\" r1=\"D2\" r2=\"D3\"/><v>10</v></c><c r=\"B3\"><v>11</v></c></row><row r=\"4\"><c r=\"A4\"><v>12</v></c><c r=\"B4\"><v>13</v></c></row></sheetData>",
                )
        };
        crate::ooxml::rewrite_zip_with_replacements(
            &source,
            &source,
            BTreeMap::from([("xl/worksheets/sheet1.xml".into(), xml.into_bytes())]),
        )
        .unwrap();
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let imported = crate::spreadsheet::import_spreadsheet_file_streaming(
            crate::spreadsheet::SpreadsheetFileImportRequest {
                model_root: &dir.join("models"),
                path: &source,
                project_id: None,
                session_id: None,
                title: "Data table".into(),
            },
            &SpreadsheetOperationContext::default(),
        )
        .unwrap()
        .unwrap();
        (source, imported.model_id)
    }

    #[test]
    fn native_whatif_preservation_reason_is_typed_for_sheet_names() {
        use calamine::{Data, Reader};
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        for (index, name) in ["Model", "not found", "permission denied"]
            .iter()
            .enumerate()
        {
            let dir = tempfile::tempdir().unwrap();
            let source = dir.path().join(format!("native-{index}.xlsx"));
            std::fs::write(
                &source,
                include_bytes!("../../tests/fixtures/whatif-native-label-control.xlsx"),
            )
            .unwrap();
            let xml = {
                let mut z = zip::ZipArchive::new(std::fs::File::open(&source).unwrap()).unwrap();
                crate::ooxml::zip_text(&mut z, "xl/workbook.xml")
                    .unwrap()
                    .replace("name=\"not found\"", &format!("name=\"{name}\""))
            };
            crate::ooxml::rewrite_zip_with_replacements(
                &source,
                &source,
                BTreeMap::from([("xl/workbook.xml".into(), xml.into_bytes())]),
            )
            .unwrap();
            let imported = crate::spreadsheet::import_spreadsheet_file_streaming(
                crate::spreadsheet::SpreadsheetFileImportRequest {
                    model_root: &dir.path().join("models"),
                    path: &source,
                    project_id: None,
                    session_id: None,
                    title: "Native What-If trace".into(),
                },
                &SpreadsheetOperationContext::default(),
            )
            .unwrap()
            .unwrap();
            crate::spreadsheet::apply_operations(
                &imported.model_id,
                "user",
                vec![set_number(name, "C5", 99)],
            )
            .unwrap();
            // The imported source is an authorized model-owned destination;
            // an unrelated protected file would stop at provenance first.
            let dest = source.clone();
            let before = std::fs::read(&dest).unwrap();
            let error = export_model_artifact(
                &dest,
                ModelExportRequest {
                    model_id: &imported.model_id,
                    snapshot_id: None,
                    sheet_name: None,
                    format: "xlsx",
                    confirm_rebuild: false,
                },
                ArtifactPublication::Replace,
                &SpreadsheetOperationContext::default(),
                |_| Ok(()),
            )
            .unwrap_err();
            assert!(
                matches!(
                    error,
                    ModelExportError::WhatIfDataTablePreservationBlocked(_)
                ),
                "{error:?}"
            );
            assert_eq!(std::fs::read(&dest).unwrap(), before);
            crate::spreadsheet::undo(&imported.model_id).unwrap();
            let recovered = dir.path().join("recovered.xlsx");
            export_model_xlsx(&imported.model_id, None, &recovered, false).unwrap();
            let mut zip = zip::ZipArchive::new(std::fs::File::open(&recovered).unwrap()).unwrap();
            let xml = crate::ooxml::zip_text(&mut zip, "xl/worksheets/sheet1.xml").unwrap();
            assert!(xml.contains("t=\"dataTable\"") && xml.contains("ref=\"C4:D5\""));
            let mut wb = crate::spreadsheet::open_calamine_workbook(&recovered).unwrap();
            assert_eq!(
                wb.worksheet_range(name).unwrap().get_value((4, 2)),
                Some(&Data::Float(12.0))
            );
            assert_eq!(std::fs::read(&source).unwrap(), before);
        }
    }

    fn set_number(sheet: &str, cell: &str, value: i64) -> SpreadsheetModelOperation {
        SpreadsheetModelOperation::SetCell {
            sheet: sheet.into(),
            cell: cell.into(),
            value: Some(serde_json::json!(value)),
            formula: None,
        }
    }

    fn sheet_input(name: &str) -> SpreadsheetModelSheetInput {
        SpreadsheetModelSheetInput {
            name: name.to_string(),
            rows: vec![
                vec!["a".to_string(), "10".to_string()],
                vec!["b".to_string(), "20".to_string()],
            ],
            formulas: BTreeMap::new(),
            number_formats: BTreeMap::new(),
            start_row: Some(1),
            start_column: Some(1),
        }
    }

    #[test]
    fn rebuilt_row_heights_preserve_exact_engine_dimensions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dimensions.xlsx");
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet();
        let expected = [
            (64.0, "32"),
            (64.1, "32.05"),
            (30.0, "15"),
            (91.25, "45.625"),
        ];
        let mut row_heights = BTreeMap::new();
        for (index, (pixels, _)) in expected.iter().enumerate() {
            let points = crate::sheet_core::row_height_to_points(*pixels);
            sheet.set_row_height(index as u32, points).unwrap();
            sheet
                .write_number(index as u32, 0, (index + 1) as f64)
                .unwrap();
            row_heights.insert(index as u32 + 1, points);
        }
        workbook.save(&path).unwrap();
        preserve_rebuilt_state(
            &path,
            BTreeMap::from([(
                "xl/worksheets/sheet1.xml".into(),
                RebuiltSheetState {
                    row_heights,
                    ..Default::default()
                },
            )]),
        )
        .unwrap();
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
        let xml = crate::ooxml::zip_text(&mut archive, "xl/worksheets/sheet1.xml").unwrap();
        for (index, (_, points)) in expected.iter().enumerate() {
            assert!(
                xml.contains(&format!("ht=\"{points}\" customHeight=\"1\"")),
                "{xml}"
            );
            assert!(xml.contains(&format!("<v>{}</v>", index + 1)), "{xml}");
        }
    }

    #[test]
    fn cancelled_export_never_replaces_the_target() {
        let dir = tempfile::tempdir().unwrap();
        let model_id = model_with_sheets(dir.path(), None, vec![sheet_input("Model")]);
        let target = dir.path().join("existing.xlsx");
        std::fs::write(&target, b"existing-user-bytes").unwrap();
        let token = crate::spreadsheet::operation::SpreadsheetCancellationToken::default();
        token.cancel();
        let context = SpreadsheetOperationContext::new(
            token,
            crate::spreadsheet::operation::SpreadsheetOperationLimits::default(),
        );
        let error =
            export_model_xlsx_with_context(&model_id, None, &target, false, &context).unwrap_err();
        assert!(error.contains("spreadsheet_operation_cancelled"));
        assert_eq!(std::fs::read(&target).unwrap(), b"existing-user-bytes");
    }

    /// A one-sheet source package whose grid matches `sheet_input`.
    fn write_source_package(dir: &Path, sheet_name: &str) -> String {
        let path = dir.join("source.xlsx");
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet();
        sheet.set_name(sheet_name).unwrap();
        sheet.write_string(0, 0, "a").unwrap();
        sheet.write_number(0, 1, 10.0).unwrap();
        sheet.write_string(1, 0, "b").unwrap();
        sheet.write_number(1, 1, 20.0).unwrap();
        workbook.save(&path).unwrap();
        path.to_string_lossy().into_owned()
    }

    /// Exports are shared and attached to issues, and the model's storage
    /// path names the user's account (`/Users/<name>/...`), so no exported
    /// part may carry it, the base64 provenance manifest included. Both
    /// writers used to record it as `duckdbPath`.
    #[test]
    fn exports_never_carry_the_local_model_path() {
        let assert_no_path = |export: &Path, root: &Path| {
            let marker = root.file_name().unwrap().to_string_lossy().into_owned();
            let mut archive = zip::ZipArchive::new(std::fs::File::open(export).unwrap()).unwrap();
            for index in 0..archive.len() {
                let mut entry = archive.by_index(index).unwrap();
                let mut bytes = Vec::new();
                std::io::Read::read_to_end(&mut entry, &mut bytes).unwrap();
                assert!(
                    !String::from_utf8_lossy(&bytes).contains(&marker),
                    "{} names {marker}",
                    entry.name().unwrap()
                );
            }
            let manifest = super::super::xlsx_manifest::read_xlsx_manifest(export)
                .unwrap()
                .expect("GlassWork exports carry a manifest");
            assert!(!manifest.to_string().contains(&marker), "{manifest}");
        };
        // The rebuilt workbook: hidden metadata sheet plus manifest.
        let dir = tempfile::tempdir().unwrap();
        let model_id = model_with_sheets(dir.path(), None, vec![sheet_input("Model")]);
        let rebuilt = dir.path().join("rebuilt.xlsx");
        export_model_xlsx(&model_id, None, &rebuilt, false).unwrap();
        assert_no_path(&rebuilt, dir.path());
        // The in-place export of an edited workbook.
        let dir = tempfile::tempdir().unwrap();
        let source = PathBuf::from(write_source_package(dir.path(), "Model"));
        let model_id = import_retained(dir.path(), &source);
        apply_operations(&model_id, "user", vec![set_number("Model", "B1", 11)]).unwrap();
        let patched = dir.path().join("patched.xlsx");
        let message = export_model_xlsx(&model_id, None, &patched, false).unwrap();
        assert!(message.starts_with("Lossless in-place export"), "{message}");
        assert_no_path(&patched, dir.path());
        crate::spreadsheet::evict_session(&model_id);
    }

    fn cancel_when_rendering() -> SpreadsheetOperationContext {
        let token = crate::spreadsheet::operation::SpreadsheetCancellationToken::default();
        let cancellation = token.clone();
        SpreadsheetOperationContext::new(
            token,
            crate::spreadsheet::operation::SpreadsheetOperationLimits::default(),
        )
        .with_progress(move |progress| {
            if progress.message == "Writing workbook export" {
                cancellation.cancel();
            }
        })
    }

    /// Agent exports pass the run's candidate re-check here: every name the
    /// allocator selects after a collision is judged, and a refusal commits
    /// nothing.
    #[test]
    fn new_version_export_refuses_a_rejected_candidate_and_commits_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let model = model_with_sheets(dir.path(), None, vec![sheet_input("Data")]);
        let taken = dir.path().join("report_v02.xlsx");
        let refused = dir.path().join("report_v03.xlsx");
        std::fs::write(&taken, b"other writer").unwrap();
        let mut judged = Vec::new();
        let error = export_model_artifact(
            &taken,
            ModelExportRequest {
                model_id: &model,
                snapshot_id: None,
                sheet_name: None,
                format: "xlsx",
                confirm_rebuild: false,
            },
            ArtifactPublication::NewVersion,
            &SpreadsheetOperationContext::default(),
            |candidate| {
                judged.push(candidate.to_path_buf());
                if candidate == taken {
                    Ok(())
                } else {
                    Err("candidate refused".into())
                }
            },
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("candidate refused"), "{error}");
        assert_eq!(judged, vec![taken.clone(), refused.clone()]);
        assert!(!refused.exists());
        assert_eq!(std::fs::read(&taken).unwrap(), b"other writer");
    }

    #[test]
    fn release_safety_concurrent_spreadsheet_versions_return_and_record_complete_outputs() {
        use calamine::Reader;
        use std::sync::{Arc, Barrier};
        let dir = tempfile::tempdir().unwrap();
        let model = model_with_sheets(dir.path(), None, vec![sheet_input("Data")]);
        for format in ["xlsx", "csv"] {
            let candidate = dir.path().join(format!("report_v02.{format}"));
            let barrier = Arc::new(Barrier::new(4));
            let workers: Vec<_> = (0..4)
                .map(|_| {
                    let model = model.clone();
                    let candidate = candidate.clone();
                    let barrier = barrier.clone();
                    std::thread::spawn(move || {
                        let context =
                            SpreadsheetOperationContext::default().with_progress(move |progress| {
                                if progress.message == "Writing workbook export" {
                                    barrier.wait();
                                }
                            });
                        export_model_artifact(
                            &candidate,
                            ModelExportRequest {
                                model_id: &model,
                                snapshot_id: None,
                                sheet_name: None,
                                format,
                                confirm_rebuild: false,
                            },
                            ArtifactPublication::NewVersion,
                            &context,
                            |_| Ok(()),
                        )
                        .unwrap()
                        .path
                    })
                })
                .collect();
            let paths: std::collections::HashSet<_> = workers
                .into_iter()
                .map(|worker| worker.join().unwrap())
                .collect();
            assert_eq!(paths.len(), 4, "every exporter must own a distinct output");
            for path in paths {
                if format == "xlsx" {
                    let mut workbook = crate::spreadsheet::open_calamine_workbook(&path).unwrap();
                    let range = workbook.worksheet_range("Data").unwrap();
                    assert_eq!(range.get_value((0, 0)).unwrap().to_string(), "a");
                    assert_eq!(range.get_value((1, 1)).unwrap().to_string(), "20");
                } else {
                    assert_eq!(std::fs::read_to_string(&path).unwrap(), "a,10\nb,20\n");
                }
                let hashes = spreadsheet_model::model_export_content_hashes(
                    &model,
                    &comparable_export_path(&path).to_string_lossy(),
                )
                .unwrap();
                assert_eq!(hashes.len(), 1, "the final path must be recorded once");
                assert_eq!(
                    hashes[0],
                    spreadsheet_model::source_file_hash(&path).unwrap()
                );
            }
        }
        assert!(!std::fs::read_dir(dir.path()).unwrap().any(|entry| entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".glasswork-")));
    }

    #[test]
    fn rebuilt_export_round_trips_every_authored_number_format() {
        let dir = tempfile::tempdir().unwrap();
        let mut sheet = sheet_input("Model");
        sheet.number_formats = BTreeMap::from([
            ("A1".to_string(), "#,##0".to_string()),
            ("B1".to_string(), "$#,##0.00".to_string()),
            ("B2".to_string(), "0.0%".to_string()),
        ]);
        let expected = sheet.number_formats.clone();
        let model_id = model_with_sheets(dir.path(), None, vec![sheet]);
        let export_path = dir.path().join("formatted.xlsx");

        let message = export_model_xlsx(&model_id, None, &export_path, false).unwrap();
        assert!(message.contains("number formats"), "{message}");

        let formats = crate::spreadsheet::read_xlsx_number_format_maps(&export_path).unwrap();
        assert_eq!(formats.get("Model"), Some(&expected));

        let manifest = crate::spreadsheet::xlsx_manifest::read_xlsx_manifest(&export_path)
            .unwrap()
            .expect("GlassWork export embeds a manifest");
        // One entry per format, each naming its cells as ranges.
        assert_eq!(
            manifest["numberFormatRanges"]["Model"],
            serde_json::json!({"#,##0": ["A1"], "$#,##0.00": ["B1"], "0.0%": ["B2"]})
        );
        assert!(manifest.get("numberFormats").is_none());
        crate::spreadsheet::evict_session(&model_id);
    }

    #[test]
    fn provenance_sources_survive_three_fresh_xlsx_import_export_cycles() {
        let dir = tempfile::tempdir().unwrap();
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let common = "long-imported-source-id-".repeat(2);
        let sources = vec![
            SpreadsheetModelSourceInput {
                source_id: Some(format!("{common}alpha")),
                title: "Alpha source".into(),
                uri: Some("https://example.com/source/alpha".into()),
                source_type: Some("research".into()),
                anchor: None,
                excerpt: Some("Alpha excerpt".into()),
                retrieved_at: Some("2026-10-01T01:02:03Z".into()),
            },
            SpreadsheetModelSourceInput {
                source_id: Some(format!("{common}beta")),
                title: "Beta source".into(),
                uri: Some("https://example.com/source/beta".into()),
                source_type: Some("filing".into()),
                anchor: None,
                excerpt: Some("Beta excerpt".into()),
                retrieved_at: Some("2026-10-02T04:05:06Z".into()),
            },
        ];
        let mut model_id = create_model(
            &dir.path().join("models"),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Provenance cycles".into(),
                source_path: None,
                format: "xlsx".into(),
                sheets: vec![sheet_input("Model")],
                sources,
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap()
        .model_id;
        let expected = vec![
            vec![
                json!("Alpha source"),
                json!("https://example.com/source/alpha"),
                json!("research"),
                json!("Alpha excerpt"),
                json!("2026-10-01T01:02:03Z"),
            ],
            vec![
                json!("Beta source"),
                json!("https://example.com/source/beta"),
                json!("filing"),
                json!("Beta excerpt"),
                json!("2026-10-02T04:05:06Z"),
            ],
        ];

        for cycle in 1..=3 {
            apply_operations(
                &model_id,
                "user",
                vec![SpreadsheetModelOperation::SetCells {
                    sheet_name: "Model".into(),
                    cells: vec![SpreadsheetCellEdit {
                        cached_value_type: None,
                        cell_ref: "A1".into(),
                        value: Some(json!(format!("cycle {cycle}"))),
                        formula: None,
                        number_format: None,
                    }],
                }],
            )
            .unwrap();
            let export_path = dir.path().join(format!("cycle-{cycle}.xlsx"));
            export_model_xlsx(&model_id, None, &export_path, false).unwrap();
            let manifest = crate::spreadsheet::xlsx_manifest::read_xlsx_manifest(&export_path)
                .unwrap()
                .expect("every edited export must carry the current model manifest");
            assert_eq!(manifest["modelId"], json!(model_id));
            assert_eq!(manifest["sources"].as_array().unwrap().len(), 2);

            let previous_model_id = model_id;
            let imported = crate::spreadsheet::import_spreadsheet_file_streaming(
                crate::spreadsheet::SpreadsheetFileImportRequest {
                    model_root: &dir.path().join("models"),
                    path: &export_path,
                    project_id: None,
                    session_id: None,
                    title: format!("Fresh cycle {cycle}"),
                },
                &SpreadsheetOperationContext::default(),
            )
            .unwrap()
            .expect("XLSX provenance export must use the bounded fresh-import path");
            assert_ne!(imported.model_id, previous_model_id);
            model_id = imported.model_id;

            let source_rows = query_model(
                &model_id,
                "SELECT title, uri, source_type, excerpt, retrieved_at
                 FROM sources ORDER BY title",
                10,
            )
            .unwrap();
            assert_eq!(source_rows.rows, expected, "cycle {cycle}");
            let ids = query_model(&model_id, "SELECT id FROM sources", 10).unwrap();
            assert_eq!(ids.rows.len(), 2, "cycle {cycle}");
            assert_ne!(ids.rows[0][0], ids.rows[1][0], "cycle {cycle}");
            crate::spreadsheet::evict_session(&previous_model_id);
        }
        crate::spreadsheet::evict_session(&model_id);
    }

    #[test]
    fn rebuilt_export_preserves_scalar_types_without_guessing_from_display_text() {
        let dir = tempfile::tempdir().unwrap();
        let model_id = model_with_sheets(dir.path(), None, vec![sheet_input("Model")]);
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::SetCells {
                sheet_name: "Model".to_string(),
                cells: vec![
                    SpreadsheetCellEdit {
                        cached_value_type: None,
                        cell_ref: "A1".to_string(),
                        // Current engine input semantics use Excel's leading
                        // apostrophe to force numeric-looking text.
                        value: Some(serde_json::json!("'001")),
                        formula: None,
                        number_format: None,
                    },
                    SpreadsheetCellEdit {
                        cached_value_type: None,
                        cell_ref: "B1".to_string(),
                        value: Some(serde_json::json!(true)),
                        formula: None,
                        number_format: None,
                    },
                    SpreadsheetCellEdit {
                        cached_value_type: None,
                        cell_ref: "C1".to_string(),
                        value: Some(serde_json::json!(42)),
                        formula: None,
                        number_format: None,
                    },
                ],
            }],
        )
        .unwrap();
        let export_path = dir.path().join("typed.xlsx");
        export_model_xlsx(&model_id, None, &export_path, false).unwrap();

        let context = SpreadsheetOperationContext::default();
        let plan = crate::spreadsheet::plan_xlsx_stream(&export_path, &context).unwrap();
        let mut cells = Vec::new();
        crate::spreadsheet::stream_xlsx_cells(&export_path, &plan, &context, &mut |cell| {
            cells.push(cell);
            Ok(())
        })
        .unwrap();
        let value_at = |column| {
            cells
                .iter()
                .find(|cell| cell.row == 1 && cell.column == column)
                .and_then(|cell| cell.value_json.clone())
        };
        assert_eq!(value_at(1), Some(serde_json::json!("001")));
        assert_eq!(value_at(2), Some(serde_json::json!(true)));
        assert_eq!(value_at(3), Some(serde_json::json!(42)));
    }

    #[test]
    fn rebuilt_export_preserves_raw_formula_caches_and_text_result_types() {
        use calamine::{Data, Reader};
        let dir = tempfile::tempdir().unwrap();
        let model_id = model_with_sheets(dir.path(), None, vec![sheet_input("Model")]);
        let formulas = [
            ("A1", "=1/3", "0.00"),
            ("B1", "=106.027*1.2", "$#,##0.000"),
            ("C1", "=2.2195", "0.00\"x\""),
            ("D1", "=TRUE()", "General"),
            ("E1", "=\"00123\"", "General"),
            ("F1", "=\"TRUE\"", "General"),
            ("G1", "=\"\"", "General"),
            ("H1", "=1/0", "General"),
            ("I1", "=\"  retained text  \"", "General"),
        ];
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::SetCells {
                sheet_name: "Model".into(),
                cells: formulas
                    .into_iter()
                    .map(|(cell, formula, format)| SpreadsheetCellEdit {
                        cached_value_type: None,
                        cell_ref: cell.into(),
                        value: None,
                        formula: Some(formula.into()),
                        number_format: Some(
                            crate::spreadsheet::ops::SpreadsheetNumberFormat::Code(format.into()),
                        ),
                    })
                    .collect(),
            }],
        )
        .unwrap();
        let export_path = dir.path().join("formula-caches.xlsx");
        export_model_xlsx(&model_id, None, &export_path, false).unwrap();
        let mut workbook = crate::spreadsheet::open_calamine_workbook(&export_path).unwrap();
        let range = workbook.worksheet_range("Model").unwrap();
        assert_eq!(range.get_value((0, 0)), Some(&Data::Float(1.0 / 3.0)));
        assert_eq!(range.get_value((0, 1)), Some(&Data::Float(106.027 * 1.2)));
        assert_eq!(range.get_value((0, 2)), Some(&Data::Float(2.2195)));
        assert_eq!(range.get_value((0, 3)), Some(&Data::Bool(true)));
        assert_eq!(range.get_value((0, 5)), Some(&Data::String("TRUE".into())));
        assert_eq!(
            range.get_value((0, 7)),
            Some(&Data::Error(calamine::CellErrorType::Div0))
        );
        assert_eq!(
            range.get_value((0, 8)),
            Some(&Data::String("  retained text  ".into()))
        );
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&export_path).unwrap()).unwrap();
        let xml = crate::ooxml::zip_text_optional(&mut archive, "xl/worksheets/sheet1.xml")
            .unwrap()
            .unwrap();
        // Calamine intentionally coerces numeric-looking t="str" formula
        // caches to numbers, so inspect the native XML for this type edge.
        let numeric_text = xml
            .split("<c r=\"E1\"")
            .nth(1)
            .unwrap()
            .split("</c>")
            .next()
            .unwrap();
        assert!(numeric_text.contains("t=\"str\""), "{numeric_text}");
        assert!(numeric_text.contains("<v>00123</v>"), "{numeric_text}");
        assert!(xml.contains("t=\"str\"><f>\"\"</f><v></v>"), "{xml}");
        let formulas = workbook.worksheet_formula("Model").unwrap();
        assert_eq!(formulas.get_value((0, 1)).unwrap(), "106.027*1.2");
        crate::spreadsheet::evict_session(&model_id);
    }

    #[test]
    fn rebuilt_export_preserves_untouched_typed_import_formula_caches() {
        use crate::storage::spreadsheet_model::{
            create_model_streaming, SpreadsheetModelStreamCell, SpreadsheetModelStreamInput,
            SpreadsheetModelStreamSheet,
        };
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempfile::tempdir().unwrap();
        let context = SpreadsheetOperationContext::default();
        let created = create_model_streaming(
            &dir.path().join("duckdb"),
            SpreadsheetModelStreamInput {
                project_id: None,
                session_id: None,
                title: "Typed imported caches".into(),
                source_path: None,
                format: "xlsx".into(),
                sheets: vec![SpreadsheetModelStreamSheet {
                    name: "Model".into(),
                    start_row: 1,
                    start_column: 1,
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
            &context,
            |sink| {
                for (column, (formula, value, display)) in [
                    ("=\"00123\"", serde_json::json!("00123"), "00123"),
                    ("=\"TRUE\"", serde_json::json!("TRUE"), "TRUE"),
                    ("=\"\"", serde_json::json!(""), ""),
                    ("=1/3", serde_json::json!(1.0 / 3.0), "0.33"),
                ]
                .into_iter()
                .enumerate()
                {
                    sink(SpreadsheetModelStreamCell {
                        sheet_index: 0,
                        row: 1,
                        column: column + 1,
                        display_value: Some(display.into()),
                        value_type: Some(
                            crate::storage::spreadsheet_grid::value_type_of_json(&value).into(),
                        ),
                        value_json: Some(value),
                        formula: Some(formula.into()),
                        number_format: None,
                        style: None,
                    })?;
                }
                Ok(())
            },
        )
        .unwrap();
        let path = dir.path().join("typed-import.xlsx");
        export_model_xlsx(&created.model_id, None, &path, false).unwrap();
        let mut archive = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
        let xml = crate::ooxml::zip_text_optional(&mut archive, "xl/worksheets/sheet1.xml")
            .unwrap()
            .unwrap();
        for expected in [
            r#"<c r="A1" t="str"><f>"00123"</f><v>00123</v></c>"#,
            r#"<c r="B1" t="str"><f>"TRUE"</f><v>TRUE</v></c>"#,
            r#"<c r="C1" t="str"><f>""</f><v></v></c>"#,
            r#"<c r="D1"><f>1/3</f><v>0.3333333333333333</v></c>"#,
        ] {
            assert!(xml.contains(expected), "missing {expected} in {xml}");
        }
        assert_eq!(
            spreadsheet_model::model_applied_batches(&created.model_id).unwrap(),
            0,
            "export must preserve native cache types without an engine edit"
        );
    }

    #[test]
    fn rebuilt_export_retains_dimensions_comments_and_source_links_as_notes() {
        let dir = tempfile::tempdir().unwrap();
        let model_id = model_with_sheets(dir.path(), None, vec![sheet_input("Model")]);
        apply_operations(
            &model_id,
            "user",
            vec![
                SpreadsheetModelOperation::SetColumnWidth {
                    sheet_name: "Model".into(),
                    col: 1,
                    width: 320.0,
                },
                SpreadsheetModelOperation::SetRowHeight {
                    sheet_name: "Model".into(),
                    row: 3,
                    height: 64.0,
                },
                SpreadsheetModelOperation::AddComment {
                    sheet: "Model".into(),
                    cell: "A1".into(),
                    author: Some("Analyst".into()),
                    body: "First source note".into(),
                },
                SpreadsheetModelOperation::AddComment {
                    sheet: "Model".into(),
                    cell: "A1".into(),
                    author: Some("Reviewer".into()),
                    body: "Retain both annotations".into(),
                },
                SpreadsheetModelOperation::AddComment {
                    sheet: "Model".into(),
                    cell: "D8".into(),
                    author: Some("Analyst".into()),
                    body: "Note on an empty cell".into(),
                },
                SpreadsheetModelOperation::AttachSource {
                    sheet: "Model".into(),
                    cell: "B1".into(),
                    title: "Annual filing".into(),
                    uri: Some("https://example.com/filing?a=1&b=2".into()),
                    source_type: None,
                    anchor: None,
                    excerpt: Some("Reported input".into()),
                },
            ],
        )
        .unwrap();
        let export_path = dir.path().join("annotations.xlsx");
        let message = export_model_xlsx(&model_id, None, &export_path, false).unwrap();
        assert!(message.contains("modeled row/column sizes"), "{message}");
        assert!(
            message.contains("modeled comments as Excel Notes"),
            "{message}"
        );
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&export_path).unwrap()).unwrap();
        let sheet = crate::ooxml::zip_text_optional(&mut archive, "xl/worksheets/sheet1.xml")
            .unwrap()
            .unwrap();
        assert!(sheet.contains("customWidth=\"1\""), "{sheet}");
        assert!(sheet.contains("ht=\"32\" customHeight=\"1\""), "{sheet}");
        let comments = crate::ooxml::zip_text_optional(&mut archive, "xl/comments1.xml")
            .unwrap()
            .unwrap();
        for text in [
            "ref=\"A1\"",
            "Analyst:",
            "First source note",
            "Reviewer:",
            "Retain both annotations",
            "ref=\"D8\"",
            "Note on an empty cell",
            "ref=\"B1\"",
            "Source: Annual filing",
            "https://example.com/filing?a=1&amp;b=2",
            "Reported input",
        ] {
            assert!(comments.contains(text), "Missing {text}: {comments}");
        }
        let rels =
            crate::ooxml::zip_text_optional(&mut archive, "xl/worksheets/_rels/sheet1.xml.rels")
                .unwrap()
                .unwrap();
        assert!(rels.contains("relationships/comments"));
        assert!(rels.contains("relationships/vmlDrawing"));
        crate::spreadsheet::evict_session(&model_id);
    }

    #[test]
    fn surgery_export_embeds_and_satisfies_the_same_format_contract() {
        let dir = tempfile::tempdir().unwrap();
        let source = write_source_package(dir.path(), "Data");
        let mut sheet = sheet_input("Data");
        sheet
            .number_formats
            .insert("B1".to_string(), "$#,##0.00".to_string());
        let model_id = model_with_sheets(dir.path(), Some(source), vec![sheet]);
        // One ledger op keeps this on the surgery path — a zero-op model
        // short-circuits to the unedited byte-copy instead.
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::SetCells {
                sheet_name: "Data".to_string(),
                cells: vec![SpreadsheetCellEdit {
                    cached_value_type: None,
                    cell_ref: "A9".to_string(),
                    value: Some(serde_json::json!(0.0)),
                    formula: None,
                    number_format: None,
                }],
            }],
        )
        .unwrap();
        let export_path = dir.path().join("surgery_formatted.xlsx");

        let message = export_model_xlsx(&model_id, None, &export_path, false).unwrap();
        assert!(message.contains("Lossless in-place export"), "{message}");
        let formats = crate::spreadsheet::read_xlsx_number_format_maps(&export_path).unwrap();
        assert_eq!(
            formats
                .get("Data")
                .and_then(|sheet| sheet.get("B1"))
                .map(String::as_str),
            Some("$#,##0.00")
        );
        let manifest = crate::spreadsheet::xlsx_manifest::read_xlsx_manifest(&export_path)
            .unwrap()
            .expect("both export paths embed the same contract");
        assert_eq!(
            manifest["numberFormatRanges"]["Data"],
            serde_json::json!({"$#,##0.00": ["B1"]})
        );
        crate::spreadsheet::evict_session(&model_id);
    }

    #[test]
    fn real_files_preserve_text_identifiers_and_reopen_custom_date_styles() {
        use crate::spreadsheet::ops::SpreadsheetNumberFormat;
        use calamine::{Data, Reader};
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempfile::tempdir().unwrap();
        for extension in ["xlsx", "csv"] {
            let source = dir.path().join(format!("identifiers.{extension}"));
            if extension == "xlsx" {
                let mut workbook = Workbook::new();
                let sheet = workbook.add_worksheet().set_name("Model").unwrap();
                sheet.write_string(0, 0, "Account").unwrap();
                sheet.write_string(1, 0, "00123").unwrap();
                sheet.write_string(2, 0, "00456").unwrap();
                sheet.write_number(1, 1, 42.0).unwrap();
                sheet.write_string(2, 1, "2023").unwrap();
                workbook.save(&source).unwrap();
                let mut archive =
                    zip::ZipArchive::new(std::fs::File::open(&source).unwrap()).unwrap();
                let styles = crate::ooxml::zip_text(&mut archive, "xl/styles.xml").unwrap();
                drop(archive);
                let styles = styles.replacen("<fonts", "<numFmts count=\"0\"/><fonts", 1);
                crate::ooxml::rewrite_zip_with_replacements(
                    &source,
                    &source,
                    BTreeMap::from([("xl/styles.xml".into(), styles.into_bytes())]),
                )
                .unwrap();
            } else {
                std::fs::write(&source, "Account,Value\n00123,42\n00456,2023\n").unwrap();
            }
            let imported = crate::spreadsheet::import_spreadsheet_file_streaming(
                crate::spreadsheet::SpreadsheetFileImportRequest {
                    model_root: dir.path(),
                    path: &source,
                    project_id: None,
                    session_id: None,
                    title: "Identifiers".into(),
                },
                &SpreadsheetOperationContext::default(),
            )
            .unwrap()
            .unwrap();
            let sheet = crate::storage::spreadsheet_model::project_model(&imported.model_id, None)
                .unwrap()
                .sheets[0]
                .name
                .clone();
            apply_operations(
                &imported.model_id,
                "agent",
                vec![SpreadsheetModelOperation::SetCells {
                    sheet_name: sheet.clone(),
                    cells: vec![
                        SpreadsheetCellEdit {
                            cached_value_type: None,
                            cell_ref: "A1".into(),
                            value: Some(serde_json::json!("Account ID")),
                            formula: None,
                            number_format: None,
                        },
                        SpreadsheetCellEdit {
                            cached_value_type: None,
                            cell_ref: "C2".into(),
                            value: Some(serde_json::json!(46037)),
                            formula: None,
                            number_format: Some(SpreadsheetNumberFormat::Code("yyyy-mm-dd".into())),
                        },
                        SpreadsheetCellEdit {
                            cached_value_type: None,
                            cell_ref: "C3".into(),
                            value: Some(serde_json::json!("'#VALUE!")),
                            formula: None,
                            number_format: None,
                        },
                    ],
                }],
            )
            .unwrap();
            let output = dir.path().join(format!("from-{extension}.xlsx"));
            export_model_xlsx(&imported.model_id, None, &output, false).unwrap();
            crate::spreadsheet::evict_session(&imported.model_id);
            // Reopen with a reader independent of our importer and calculator.
            let mut reopened = crate::spreadsheet::open_calamine_workbook(&output).unwrap();
            let range = reopened.worksheet_range(&sheet).unwrap();
            assert_eq!(range.get_value((1, 0)), Some(&Data::String("00123".into())));
            assert_eq!(range.get_value((2, 0)), Some(&Data::String("00456".into())));
            assert_eq!(range.get_value((1, 1)), Some(&Data::Float(42.0)));
            if extension == "xlsx" {
                assert_eq!(range.get_value((2, 1)), Some(&Data::String("2023".into())));
            }
            assert!(matches!(range.get_value((1, 2)), Some(Data::DateTime(_))));
            assert_eq!(
                range.get_value((2, 2)),
                Some(&Data::String("#VALUE!".into()))
            );
            let formats = crate::spreadsheet::read_xlsx_number_format_maps(&output).unwrap();
            assert_eq!(formats[&sheet]["C2"], "yyyy-mm-dd");
            if extension == "xlsx" {
                let before =
                    crate::spreadsheet::package_integrity::inspect_workbook_integrity(&source)
                        .unwrap();
                let after =
                    crate::spreadsheet::package_integrity::inspect_workbook_integrity(&output)
                        .unwrap();
                let comparison = after.compare(&before);
                assert_eq!(comparison["changedScalarCount"], 1, "{comparison}");
                assert_eq!(comparison["changedScalars"][0]["cell"], "A1");
                assert_eq!(comparison["addedScalarCount"], 2);
                assert_eq!(comparison["addedScalars"][0]["cell"], "C2");
                assert_eq!(comparison["changedScalarTypeCount"], 0);
            }
            if let Ok(evidence) = std::env::var("GLASSWORK_ROUNDTRIP_EVIDENCE_DIR") {
                std::fs::create_dir_all(&evidence).unwrap();
                std::fs::copy(
                    &source,
                    Path::new(&evidence).join(format!("source.{extension}")),
                )
                .unwrap();
                std::fs::copy(
                    &output,
                    Path::new(&evidence).join(format!("from-{extension}.xlsx")),
                )
                .unwrap();
            }
        }
    }

    /// Opt-in real-file check that exercises the actual import/apply/export
    /// path without placing a private financial workbook in the repository.
    #[test]
    #[ignore = "set GLASSWORK_ROUNDTRIP_SOURCE to a local workbook; never edits that file"]
    fn real_workbook_add_delete_roundtrip() {
        let source = PathBuf::from(std::env::var("GLASSWORK_ROUNDTRIP_SOURCE").unwrap());
        let dir = tempfile::tempdir().unwrap();
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let imported = crate::spreadsheet::import_spreadsheet_file_streaming(
            crate::spreadsheet::SpreadsheetFileImportRequest {
                model_root: &dir.path().join("models"),
                path: &source,
                project_id: None,
                session_id: None,
                title: "Roundtrip preservation probe".into(),
            },
            &SpreadsheetOperationContext::default(),
        )
        .unwrap()
        .unwrap();
        apply_operations(
            &imported.model_id,
            "user",
            vec![
                SpreadsheetModelOperation::AddSheet {
                    name: "ZZ_TransportTest".into(),
                    index: None,
                },
                SpreadsheetModelOperation::DeleteSheet {
                    name: "ZZ_TransportTest".into(),
                },
            ],
        )
        .unwrap();
        let output = std::env::var("GLASSWORK_ROUNDTRIP_OUTPUT")
            .map(PathBuf::from)
            .unwrap_or_else(|_| dir.path().join("roundtrip.xlsx"));
        let message = export_model_xlsx(&imported.model_id, None, &output, false).unwrap();
        assert!(message.contains("Lossless in-place export"), "{message}");
        let before =
            crate::spreadsheet::package_integrity::inspect_workbook_integrity(&source).unwrap();
        let after =
            crate::spreadsheet::package_integrity::inspect_workbook_integrity(&output).unwrap();
        let comparison = after.compare(&before);
        eprintln!(
            "roundtrip counts: {}",
            serde_json::json!({
                "ok": comparison["ok"], "scalarChanges": comparison["changedScalarCount"],
                "newErrors": comparison["newCachedErrorCount"], "missingCaches": comparison["lostFormulaCacheCount"],
                "changedFormulaCaches": comparison["changedFormulaCacheCount"],
            })
        );
        assert_eq!(comparison["ok"], true, "{comparison}");
        for field in [
            "changedScalarCount",
            "removedScalarCount",
            "addedScalarCount",
            "changedScalarTypeCount",
        ] {
            assert_eq!(
                comparison[field], 0,
                "unexpected untouched scalar changes: {comparison}"
            );
        }
        // A no-op sheet lifecycle must not change cached calculations except
        // directly volatile formulas (e.g. a source saved before today's date).
        after.assert_unchanged_formula_caches_except_volatile(&before);
        eprintln!("roundtrip output: {}", output.display());
        crate::spreadsheet::evict_session(&imported.model_id);
    }

    #[test]
    fn retained_export_preserves_typed_formula_caches_and_opaque_charts() {
        use crate::spreadsheet::package_integrity::inspect_workbook_integrity;
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.xlsx");
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet().set_name("Model").unwrap();
        sheet
            .write_formula(0, 0, Formula::new("=\"\"").set_result(""))
            .unwrap();
        sheet
            .write_formula(0, 1, Formula::new("=\"00123\"").set_result("00123"))
            .unwrap();
        sheet
            .write_formula(0, 2, Formula::new("=1/0").set_result("#DIV/0!"))
            .unwrap();
        sheet
            .write_formula(
                0,
                3,
                Formula::new("=_FV(A2,\"Price\")").set_result("137.26"),
            )
            .unwrap();
        sheet
            .write_formula(0, 4, Formula::new("=D1*2").set_result("274.52"))
            .unwrap();
        sheet.write_number(1, 0, 10.0).unwrap();
        let mut chart = rust_xlsxwriter::Chart::new(rust_xlsxwriter::ChartType::Column);
        chart.add_series().set_values(("Model", 1, 0, 1, 0));
        sheet.insert_chart(3, 0, &chart).unwrap();
        workbook.save(&source).unwrap();
        preserve_rebuilt_state(
            &source,
            BTreeMap::from([(
                "xl/worksheets/sheet1.xml".into(),
                RebuiltSheetState {
                    typed_values: BTreeMap::from([
                        ("A1".into(), ("str".into(), String::new())),
                        ("B1".into(), ("str".into(), "00123".into())),
                    ]),
                    ..Default::default()
                },
            )]),
        )
        .unwrap();
        let sheet_xml = {
            let mut archive = zip::ZipArchive::new(std::fs::File::open(&source).unwrap()).unwrap();
            crate::ooxml::zip_text(&mut archive, "xl/worksheets/sheet1.xml").unwrap()
                .replace("</sheetData>", "<row r=\"3\"><c r=\"A3\"><f t=\"dataTable\" ref=\"A3:B4\" dt2D=\"1\" r1=\"D2\" r2=\"D3\"/><v>10</v></c></row></sheetData>")
        };
        crate::ooxml::rewrite_zip_with_replacements(
            &source,
            &source,
            BTreeMap::from([("xl/worksheets/sheet1.xml".into(), sheet_xml.into_bytes())]),
        )
        .unwrap();
        // Opaque modern chart content must survive even when it is not one
        // of the editable/renderable chart dialects supported by the model.
        let opaque = inject_extended_chart(&source);
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let imported = crate::spreadsheet::import_spreadsheet_file_streaming(
            crate::spreadsheet::SpreadsheetFileImportRequest {
                model_root: &dir.path().join("models"),
                path: &source,
                project_id: None,
                session_id: None,
                title: "Retained caches".into(),
            },
            &SpreadsheetOperationContext::default(),
        )
        .unwrap()
        .unwrap();
        apply_operations(
            &imported.model_id,
            "user",
            vec![
                SpreadsheetModelOperation::AddSheet {
                    name: "Temporary".into(),
                    index: None,
                },
                SpreadsheetModelOperation::DeleteSheet {
                    name: "Temporary".into(),
                },
                SpreadsheetModelOperation::InsertRows {
                    sheet_name: "Model".into(),
                    row: 100,
                    count: 1,
                },
                SpreadsheetModelOperation::InsertCols {
                    sheet_name: "Model".into(),
                    col: 100,
                    count: 1,
                },
            ],
        )
        .unwrap();
        let output = dir.path().join("output.xlsx");
        let message = export_model_xlsx(&imported.model_id, None, &output, false).unwrap();
        assert!(message.contains("Lossless in-place export"), "{message}");
        assert!(
            message.contains("1 what-if data-table formula(s)"),
            "{message}"
        );
        let warnings = spreadsheet_model::model_import_warnings(&imported.model_id).unwrap();
        assert!(
            warnings.iter().any(|warning| matches!(warning,
                crate::sheet_core::ops::SpreadsheetImportWarning::UncalculatedDataTables {
                    sheet, formula_count: 1
                } if sheet == "Model"
            )),
            "{warnings:?}"
        );
        let before = inspect_workbook_integrity(&source).unwrap();
        let after = inspect_workbook_integrity(&output).unwrap();
        assert_eq!(
            after.compare(&before)["ok"],
            true,
            "{}",
            after.compare(&before)
        );
        assert_eq!(after.summary()["emptyStringFormulaCacheCount"], 1);
        assert_eq!(after.summary()["chartCount"], 1);
        assert_eq!(after.summary()["extendedChartCount"], 1);
        assert_eq!(after.summary()["formulaCount"], 6);
        assert_eq!(after.summary()["cachedErrorCount"], 1);
        assert_extended_chart_wired(&output, &opaque);
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&output).unwrap()).unwrap();
        let xml = crate::ooxml::zip_text(&mut archive, "xl/worksheets/sheet1.xml").unwrap();
        assert!(
            xml.contains("t=\"str\"><f>&quot;00123&quot;</f><v>00123</v>"),
            "{xml}"
        );
        assert!(xml.contains("t=\"dataTable\" ref=\"A3:B4\""), "{xml}");
        // Updating a precedent cannot make an unavailable add-in result
        // current. Keep its original cache and surface that limitation both
        // in the export receipt and the durable file diagnostics.
        apply_operations(
            &imported.model_id,
            "user",
            vec![SpreadsheetModelOperation::SetCell {
                sheet: "Model".into(),
                cell: "A2".into(),
                value: Some(serde_json::json!(20)),
                formula: None,
            }],
        )
        .unwrap();
        let stale = dir.path().join("unavailable-calculation.xlsx");
        let message = export_model_xlsx(&imported.model_id, None, &stale, false).unwrap();
        assert!(
            message.contains("Retained cached results may be stale"),
            "{message}"
        );
        let stale = inspect_workbook_integrity(&stale).unwrap().summary();
        assert_eq!(stale["recordedCalculationLimitCount"], 2, "{stale}");
        assert!(stale["recordedCalculationLimits"][0]["message"]
            .as_str()
            .unwrap()
            .contains("may be stale"));
        // An explicit value replacement at a data-table anchor wins over the
        // retained metadata, even when its numeric value happens to match.
        apply_operations(
            &imported.model_id,
            "user",
            vec![SpreadsheetModelOperation::SetCell {
                sheet: "Model".into(),
                cell: "$A$3".into(),
                value: Some(serde_json::json!(10)),
                formula: None,
            }],
        )
        .unwrap();
        let overwritten = dir.path().join("replaced-table.xlsx");
        export_model_xlsx(&imported.model_id, None, &overwritten, false).unwrap();
        assert_eq!(
            inspect_workbook_integrity(&overwritten).unwrap().summary()["formulaCount"],
            5
        );
        // Undo cancels the write in the same replay that tracks sheets;
        // the data-table anchor must regain its retained source formula.
        crate::spreadsheet::undo(&imported.model_id).unwrap();
        let restored = dir.path().join("restored-table.xlsx");
        export_model_xlsx(&imported.model_id, None, &restored, false).unwrap();
        assert_eq!(
            inspect_workbook_integrity(&restored).unwrap().summary()["formulaCount"],
            6
        );
        // A write under an intermediate sheet name follows sheet identity.
        // Comparing only the original and final names would resurrect it.
        apply_operations(
            &imported.model_id,
            "user",
            vec![
                SpreadsheetModelOperation::RenameSheet {
                    old: "Model".into(),
                    new: "During".into(),
                },
                SpreadsheetModelOperation::SetCell {
                    sheet: "During".into(),
                    cell: "A3".into(),
                    value: Some(serde_json::json!(10)),
                    formula: None,
                },
                SpreadsheetModelOperation::RenameSheet {
                    old: "During".into(),
                    new: "After".into(),
                },
            ],
        )
        .unwrap();
        let renamed = dir.path().join("renamed-table.xlsx");
        export_model_xlsx(&imported.model_id, None, &renamed, false).unwrap();
        assert_eq!(
            inspect_workbook_integrity(&renamed).unwrap().summary()["formulaCount"],
            5
        );
        crate::spreadsheet::evict_session(&imported.model_id);
    }

    #[test]
    fn retained_data_table_structural_edits_translate_or_block_publication() {
        fn sheet_xml(path: &Path) -> String {
            let mut archive = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
            crate::ooxml::zip_text(&mut archive, "xl/worksheets/sheet1.xml").unwrap()
        }
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.xlsx");
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet().set_name("Model").unwrap();
        sheet.write_number(0, 0, 1.0).unwrap();
        sheet.write_number(1, 3, 2.0).unwrap();
        let formula = "<f t=\"dataTable\" ref=\"A3:B4\" dt2D=\"1\" r1=\"D2\" r2=\"D3\" ca=\"1\"/>";
        workbook.save(&source).unwrap();
        let xml = sheet_xml(&source).replace(
            "</sheetData>",
            &format!("<row r=\"3\"><c r=\"A3\">{formula}<v>10</v></c></row></sheetData>"),
        );
        crate::ooxml::rewrite_zip_with_replacements(
            &source,
            &source,
            BTreeMap::from([("xl/worksheets/sheet1.xml".into(), xml.into_bytes())]),
        )
        .unwrap();
        let original_bytes = std::fs::read(&source).unwrap();
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let imported = crate::spreadsheet::import_spreadsheet_file_streaming(
            crate::spreadsheet::SpreadsheetFileImportRequest {
                model_root: &dir.path().join("models"),
                path: &source,
                project_id: None,
                session_id: None,
                title: "Retained table".into(),
            },
            &SpreadsheetOperationContext::default(),
        )
        .unwrap()
        .unwrap();
        apply_operations(
            &imported.model_id,
            "user",
            vec![
                SpreadsheetModelOperation::InsertRows {
                    sheet_name: "Model".into(),
                    row: 1,
                    count: 2,
                },
                SpreadsheetModelOperation::InsertCols {
                    sheet_name: "Model".into(),
                    col: 1,
                    count: 1,
                },
            ],
        )
        .unwrap();
        let shifted_formula = formula
            .replace("A3:B4", "B5:C6")
            .replace("D2", "E4")
            .replace("D3", "E5");
        let output = dir.path().join("shifted.xlsx");
        assert!(export_model_xlsx(&imported.model_id, None, &output, false)
            .unwrap()
            .contains("Lossless"));
        assert!(
            sheet_xml(&output).contains(&format!("r=\"B5\">{shifted_formula}<v>10</v>")),
            "{}",
            sheet_xml(&output)
        );
        // Writes use current coordinates, but invalidate the original anchor;
        // undo restores its metadata with the structural translation intact.
        apply_operations(
            &imported.model_id,
            "user",
            vec![SpreadsheetModelOperation::SetCell {
                sheet: "Model".into(),
                cell: "B5".into(),
                value: Some(serde_json::json!(10)),
                formula: None,
            }],
        )
        .unwrap();
        export_model_xlsx(&imported.model_id, None, &output, false).unwrap();
        assert!(!sheet_xml(&output).contains("dataTable"));
        crate::spreadsheet::undo(&imported.model_id).unwrap();
        export_model_xlsx(&imported.model_id, None, &output, false).unwrap();
        assert!(sheet_xml(&output).contains(&shifted_formula));
        crate::spreadsheet::undo(&imported.model_id).unwrap();
        // Neither a new destination nor explicit rebuild confirmation may
        // publish a workbook known to have lost a retained table.
        for (index, operation) in [
            SpreadsheetModelOperation::InsertRows {
                sheet_name: "Model".into(),
                row: 4,
                count: 1,
            },
            SpreadsheetModelOperation::DeleteCols {
                sheet_name: "Model".into(),
                col: 2,
                count: 1,
            },
            SpreadsheetModelOperation::DeleteRows {
                sheet_name: "Model".into(),
                row: 2,
                count: 1,
            },
        ]
        .into_iter()
        .enumerate()
        {
            apply_operations(&imported.model_id, "user", vec![operation]).unwrap();
            let blocked = dir.path().join(format!("blocked-{index}.xlsx"));
            for (destination, confirm) in [(&blocked, false), (&blocked, true), (&source, true)] {
                let error =
                    export_model_xlsx(&imported.model_id, None, destination, confirm).unwrap_err();
                assert!(
                    error.contains("Export blocked to preserve the what-if data table"),
                    "{error}"
                );
                assert!(error.contains("Undo the conflicting edit"), "{error}");
                // Surgery's own refusal names the conflicting edit. It must
                // not be re-derived from a package scan as a failed surgery.
                assert!(
                    error.contains("deleted") || error.contains("splits"),
                    "{error}"
                );
                assert!(!error.contains("Surgery failed"), "{error}");
                assert!(!blocked.exists());
                assert_eq!(std::fs::read(&source).unwrap(), original_bytes);
            }
            crate::spreadsheet::undo(&imported.model_id).unwrap();
        }
        crate::spreadsheet::evict_session(&imported.model_id);
    }

    /// Unedited-save idempotence: zero applied batches exports the
    /// retained source package verbatim — byte-identical, no manifest,
    /// no calc normalization. The first ledger op flips the same model
    /// onto the surgery path.
    #[test]
    fn unedited_export_is_a_byte_identical_copy_of_the_source() {
        let dir = tempfile::tempdir().unwrap();
        let source = write_source_package(dir.path(), "Data");
        let source_bytes = std::fs::read(&source).unwrap();
        let model_id = model_with_sheets(dir.path(), Some(source), vec![sheet_input("Data")]);
        let export_path = dir.path().join("untouched.xlsx");

        let message = export_model_xlsx(&model_id, None, &export_path, false).unwrap();
        assert!(message.contains("Unedited export"), "{message}");
        assert_eq!(
            std::fs::read(&export_path).unwrap(),
            source_bytes,
            "an unedited save must be byte-identical to the imported original"
        );
        assert!(
            crate::spreadsheet::xlsx_manifest::read_xlsx_manifest(&export_path)
                .unwrap()
                .is_none(),
            "an unedited copy must not gain a provenance manifest"
        );

        // The first applied batch ends idempotence: same model, surgery path.
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::SetCells {
                sheet_name: "Data".to_string(),
                cells: vec![SpreadsheetCellEdit {
                    cached_value_type: None,
                    cell_ref: "A9".to_string(),
                    value: Some(serde_json::json!(0.0)),
                    formula: None,
                    number_format: None,
                }],
            }],
        )
        .unwrap();
        let edited_path = dir.path().join("edited.xlsx");
        let edited_message = export_model_xlsx(&model_id, None, &edited_path, false).unwrap();
        assert!(
            edited_message.contains("Lossless in-place export"),
            "{edited_message}"
        );
        crate::spreadsheet::evict_session(&model_id);
    }

    #[test]
    fn pdf_staging_binds_current_model_without_publishing_a_temporary_export() {
        let dir = tempfile::tempdir().unwrap();
        let source = write_source_package(dir.path(), "Data");
        let original = std::fs::read(&source).unwrap();
        let model_id =
            model_with_sheets(dir.path(), Some(source.clone()), vec![sheet_input("Data")]);
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::SetCell {
                sheet: "Data".into(),
                cell: "A9".into(),
                value: Some(serde_json::json!(42.5)),
                formula: None,
            }],
        )
        .unwrap();
        let identity = spreadsheet_model::model_ledger_identity(&model_id).unwrap();
        let staging = dir.path().join("staged.xlsx");
        let (receipt, snapshot, sequence) =
            stage_model_workbook(&model_id, &staging, false).unwrap();
        assert_eq!((snapshot, sequence), identity);
        assert_eq!(receipt.path, staging);
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&staging).unwrap()).unwrap();
        assert!(
            crate::ooxml::zip_text(&mut archive, "xl/worksheets/sheet1.xml")
                .unwrap()
                .contains("42.5")
        );
        let exports =
            spreadsheet_model::query_model(&model_id, "SELECT path FROM exports", 10).unwrap();
        assert_eq!(
            exports.row_count, 0,
            "temporary staging must not become a published export"
        );
        assert_eq!(std::fs::read(&source).unwrap(), original);
        crate::spreadsheet::evict_session(&model_id);
    }

    fn add_chart_op(sheet: &str, values: &str, categories: &str) -> SpreadsheetModelOperation {
        SpreadsheetModelOperation::AddChart {
            sheet_name: sheet.to_string(),
            anchor_cell: "D2".to_string(),
            width: None,
            height: None,
            spec: SpreadsheetChartSpec {
                kind: SpreadsheetChartKind::Column,
                placement: None,
                sparkline: None,
                title: None,
                categories: Some(categories.to_string()),
                series: vec![SpreadsheetChartSeries {
                    name: None,
                    values: values.to_string(),
                    secondary_axis: false,
                    line_on_combo: false,
                    color: None,
                    point_colors: None,
                    data_labels: None,
                    waterfall_role: None,
                }],
                x_axis: None,
                y_axis: None,
                y2_axis: None,
                legend: None,
                style: None,
            },
            chart_id: None,
        }
    }

    /// Insert a chart row directly, bypassing the pre-append validation
    /// that now rejects it — the shape a bad LEGACY ledger left behind.
    fn insert_legacy_chart(model_id: &str, id: &str, spec_json: &str) {
        let sheet_id = query_model(model_id, "SELECT id, name FROM sheets LIMIT 1", 1).unwrap();
        let sheet_name = sheet_id.rows[0][1].as_str().unwrap().to_string();
        let sheet_id = sheet_id.rows[0][0].as_str().unwrap().to_string();
        let record = get_model_record(model_id).unwrap();
        let conn = open_duckdb(&record.duckdb_path).unwrap();
        let conn = conn.lock();
        conn.execute(
            "INSERT INTO charts (
                id, model_id, sheet_id, sheet_name, anchor_cell, width_px, height_px,
                spec_json, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, 'F9', 480.0, 300.0, ?5, ?6, ?6)",
            duckdb::params![
                id,
                model_id,
                sheet_id.as_str(),
                sheet_name.as_str(),
                spec_json,
                "2020-01-01T00:00:00Z",
            ],
        )
        .unwrap();
    }

    fn chart_part_names(path: &Path) -> Vec<String> {
        let file = std::fs::File::open(path).unwrap();
        let archive = zip::ZipArchive::new(file).unwrap();
        let mut names: Vec<String> = archive
            .file_names()
            .map(|name| name.unwrap().into_owned())
            .filter(|name| name.starts_with("xl/charts/chart"))
            .collect();
        names.sort();
        names
    }

    const EMPTY_SERIES_SPEC: &str = r#"{"kind":"column","series":[]}"#;
    const DANGLING_SHEET_SPEC: &str =
        r#"{"kind":"column","series":[{"values":"Ghost!$B$1:$B$2"}]}"#;

    /// FINDING regression: one bad legacy chart row made `workbook.save()`
    /// fail in the REBUILT writer — the last-resort path — leaving the
    /// model completely unexportable. Bad charts now skip with a warning.
    #[test]
    fn rebuilt_export_skips_bad_legacy_charts_instead_of_failing() {
        let dir = tempfile::tempdir().unwrap();
        let model_id = model_with_sheets(dir.path(), None, vec![sheet_input("Data")]);
        apply_operations(
            &model_id,
            "user",
            vec![add_chart_op("Data", "Data!$B$1:$B$2", "Data!$A$1:$A$2")],
        )
        .unwrap();
        insert_legacy_chart(&model_id, "chart_legacy_empty", EMPTY_SERIES_SPEC);
        insert_legacy_chart(&model_id, "chart_legacy_dangling", DANGLING_SHEET_SPEC);

        let export_path = dir.path().join("rebuilt.xlsx");
        let message = export_model_xlsx(&model_id, None, &export_path, false)
            .expect("bad legacy charts must not make the model unexportable");
        assert!(message.contains("Rebuilt workbook"), "{message}");
        // Skipped, and named: a log line alone hid them from the user.
        assert!(
            message.contains(
                "Did not write 2 charts the model holds: the chart at Data!F9 (Chart range \
                 'Ghost!$B$1:$B$2' references sheet 'Ghost', which is not in the workbook); \
                 the chart at Data!F9 (Chart spec has no series)."
            ),
            "{message}"
        );
        assert_eq!(
            chart_part_names(&export_path),
            ["xl/charts/chart1.xml"],
            "the good chart exports; the bad ones are skipped"
        );
        crate::spreadsheet::evict_session(&model_id);
    }

    /// FINDING regression: one bad legacy chart row errored the surgery
    /// path, forcing EVERY export of the model onto the lossy rebuild.
    #[test]
    fn surgery_export_skips_bad_legacy_charts_instead_of_falling_back() {
        let dir = tempfile::tempdir().unwrap();
        let source = write_source_package(dir.path(), "Data");
        let model_id = model_with_sheets(dir.path(), Some(source), vec![sheet_input("Data")]);
        apply_operations(
            &model_id,
            "user",
            vec![add_chart_op("Data", "Data!$B$1:$B$2", "Data!$A$1:$A$2")],
        )
        .unwrap();
        insert_legacy_chart(&model_id, "chart_legacy_empty", EMPTY_SERIES_SPEC);

        let export_path = dir.path().join("surgery.xlsx");
        let message = export_model_xlsx(&model_id, None, &export_path, false).unwrap();
        assert!(
            message.starts_with("In-place export: patched"),
            "a bad legacy chart must not force the lossy rebuild: {message}"
        );
        // A chart left out is named, so the export is not lossless.
        assert!(
            message.contains(
                "Did not write 1 chart the model holds: the chart at Data!F9 (Chart spec has \
                 no series)."
            ),
            "{message}"
        );
        assert_eq!(
            chart_part_names(&export_path),
            ["xl/charts/chart1.xml"],
            "the good chart grafts in; the bad one is skipped"
        );
        crate::spreadsheet::evict_session(&model_id);
    }

    /// LOCK: the fallback reason is a typed variant, not a prose
    /// substring. If a variant is added or a message reworded, this test
    /// names the exact contract the user-facing strings must keep.
    #[test]
    fn workbook_export_fallback_descriptions_stay_distinct() {
        let no_package = WorkbookExportFallback::NoSourcePackage;
        let failed = WorkbookExportFallback::SurgeryFailed {
            error: "boom".to_string(),
        };
        let missing = WorkbookExportFallback::RetainedPackageMissing.describe();
        assert!(missing.contains("missing"), "{missing}");
        assert_ne!(missing, no_package.describe());
        assert_ne!(no_package, failed);
        let no_package_text = no_package.describe();
        let failed_text = failed.describe();
        assert!(
            no_package_text.contains("no original package"),
            "{no_package_text}"
        );
        assert!(
            failed_text.contains("in-place patch failed") && failed_text.contains("boom"),
            "{failed_text}"
        );
        assert_ne!(no_package_text, failed_text);
    }

    /// A source package with one sheet of each visibility state.
    /// `set_very_hidden` is a real rust_xlsxwriter API, so the writer can
    /// round-trip all three tokens — the rebuild path must not flatten
    /// `veryHidden` into `hidden`.
    fn write_visibility_source_package(dir: &Path) -> PathBuf {
        let path = dir.join("visibility.xlsx");
        let mut workbook = Workbook::new();
        let visible = workbook.add_worksheet();
        visible.set_name("Visible").unwrap();
        visible.write_string(0, 0, "v").unwrap();
        let hidden = workbook.add_worksheet();
        hidden.set_name("Hidden").unwrap();
        hidden.write_string(0, 0, "h").unwrap();
        hidden.set_hidden(true);
        let very_hidden = workbook.add_worksheet();
        very_hidden.set_name("VeryHidden").unwrap();
        very_hidden.write_string(0, 0, "vh").unwrap();
        very_hidden.set_very_hidden(true);
        workbook.save(&path).unwrap();
        path
    }

    fn workbook_sheet_state(package: &Path, sheet_name: &str) -> Option<String> {
        let file = std::fs::File::open(package).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        let xml = crate::ooxml::zip_text(&mut archive, "xl/workbook.xml").unwrap();
        let start = xml
            .find(format!(r#"<sheet name="{sheet_name}""#).as_str())
            .expect("sheet must exist in the rebuilt workbook");
        let end = xml[start..]
            .find('>')
            .expect("sheet element must terminate");
        let element = &xml[start..start + end];
        element.find(r#"state=""#).map(|state_at| {
            let value_start = state_at + r#"state=""#.len();
            element[value_start..]
                .find('"')
                .map(|value_end| element[value_start..value_start + value_end].to_string())
                .expect("state attribute must terminate")
        })
    }

    /// A hidden sheet that survives to a rebuilt export must still be
    /// hidden when Excel opens the file: the sheets table is the owner of
    /// record for visibility, and the rebuild writer restores it.
    ///
    /// `veryHidden` must survive as `veryHidden`. Downgrading it to
    /// `hidden` is a silent fidelity loss with teeth: Excel can unhide a
    /// `hidden` sheet from the tab strip's context menu, but a
    /// `veryHidden` one only from VBA.
    #[test]
    fn rebuild_writer_restores_hidden_sheet_state() {
        let dir = tempfile::tempdir().unwrap();
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let source = write_visibility_source_package(dir.path());
        let created = crate::spreadsheet::import_spreadsheet_file_streaming(
            crate::spreadsheet::SpreadsheetFileImportRequest {
                model_root: dir.path(),
                path: &source,
                project_id: None,
                session_id: None,
                title: "Visibility".to_string(),
            },
            &SpreadsheetOperationContext::default(),
        )
        .unwrap()
        .expect("xlsx uses the bounded importer");

        let rebuilt = dir.path().join("rebuilt.xlsx");
        write_model_xlsx_rebuilt(
            &rebuilt,
            &created.model_id,
            None,
            &SpreadsheetOperationContext::default(),
        )
        .unwrap();

        assert_eq!(workbook_sheet_state(&rebuilt, "Visible"), None);
        assert_eq!(
            workbook_sheet_state(&rebuilt, "Hidden"),
            Some("hidden".to_string())
        );
        assert_eq!(
            workbook_sheet_state(&rebuilt, "VeryHidden"),
            Some("veryHidden".to_string()),
            "veryHidden must not be flattened into hidden by the rebuild writer"
        );
        crate::spreadsheet::evict_session(&created.model_id);
    }

    /// A source workbook may legally hide its FIRST sheet — a config or
    /// lookup sheet ahead of the data is a common shape. rust_xlsxwriter
    /// defaults the active tab to worksheet 0 and `set_active` un-hides
    /// whatever it activates, so without an explicit active sheet the save
    /// itself would publish that hidden sheet.
    ///
    /// The fixture patches `workbook.xml` by hand for the same reason the
    /// bug exists: the writer cannot emit a hidden first sheet.
    #[test]
    fn rebuild_writer_keeps_a_hidden_first_sheet_hidden() {
        let dir = tempfile::tempdir().unwrap();
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let source = dir.path().join("hidden-first.xlsx");
        let mut workbook = Workbook::new();
        let config = workbook.add_worksheet();
        config.set_name("Config").unwrap();
        config.write_string(0, 0, "c").unwrap();
        let data = workbook.add_worksheet();
        data.set_name("Data").unwrap();
        data.write_string(0, 0, "d").unwrap();
        workbook.save(&source).unwrap();

        let mut archive = zip::ZipArchive::new(std::fs::File::open(&source).unwrap()).unwrap();
        let mut workbook_xml = crate::ooxml::zip_text(&mut archive, "xl/workbook.xml").unwrap();
        drop(archive);
        let marker = r#"<sheet name="Config""#;
        let insert_at = workbook_xml
            .find(marker)
            .expect("fixture must contain the Config sheet")
            + marker.len();
        workbook_xml.insert_str(insert_at, r#" state="hidden""#);
        crate::ooxml::rewrite_zip_with_replacements(
            &source,
            &source,
            BTreeMap::from([("xl/workbook.xml".to_string(), workbook_xml.into_bytes())]),
        )
        .unwrap();

        let created = crate::spreadsheet::import_spreadsheet_file_streaming(
            crate::spreadsheet::SpreadsheetFileImportRequest {
                model_root: dir.path(),
                path: &source,
                project_id: None,
                session_id: None,
                title: "Hidden first".to_string(),
            },
            &SpreadsheetOperationContext::default(),
        )
        .unwrap()
        .expect("xlsx uses the bounded importer");

        let rebuilt = dir.path().join("rebuilt.xlsx");
        write_model_xlsx_rebuilt(
            &rebuilt,
            &created.model_id,
            None,
            &SpreadsheetOperationContext::default(),
        )
        .unwrap();

        assert_eq!(
            workbook_sheet_state(&rebuilt, "Config"),
            Some("hidden".to_string()),
            "the writer's active-tab default must not un-hide the first sheet"
        );
        assert_eq!(workbook_sheet_state(&rebuilt, "Data"), None);
        crate::spreadsheet::evict_session(&created.model_id);
    }

    /// FINDING regression: a sheet named with an apostrophe (`It's`) failed
    /// `workbook.save()` on BOTH export paths once it carried a chart (the
    /// writer mishandled the `''` escape), leaving the model unexportable.
    #[test]
    fn sheet_named_with_apostrophe_exports_charts_on_both_paths() {
        let dir = tempfile::tempdir().unwrap();

        // Rebuilt path (no source package).
        let model_id = model_with_sheets(dir.path(), None, vec![sheet_input("It's")]);
        apply_operations(
            &model_id,
            "user",
            vec![add_chart_op(
                "It's",
                "'It''s'!$B$1:$B$2",
                "'It''s'!$A$1:$A$2",
            )],
        )
        .unwrap();
        let export_path = dir.path().join("apostrophe_rebuilt.xlsx");
        let message = export_model_xlsx(&model_id, None, &export_path, false)
            .expect("apostrophe sheet name must stay exportable");
        assert!(message.contains("Rebuilt workbook"), "{message}");
        assert_eq!(
            chart_part_names(&export_path),
            ["xl/charts/chart1.xml"],
            "the chart must export, not be skipped"
        );
        crate::spreadsheet::evict_session(&model_id);

        // Surgery path (donor render grafts the chart parts in).
        let source_dir = tempfile::tempdir().unwrap();
        let source = write_source_package(source_dir.path(), "It's");
        let model_id =
            model_with_sheets(source_dir.path(), Some(source), vec![sheet_input("It's")]);
        apply_operations(
            &model_id,
            "user",
            vec![add_chart_op(
                "It's",
                "'It''s'!$B$1:$B$2",
                "'It''s'!$A$1:$A$2",
            )],
        )
        .unwrap();
        let export_path = source_dir.path().join("apostrophe_surgery.xlsx");
        let message = export_model_xlsx(&model_id, None, &export_path, false).unwrap();
        assert!(
            message.contains("Lossless in-place export"),
            "the donor render must survive the apostrophe: {message}"
        );
        assert_eq!(chart_part_names(&export_path), ["xl/charts/chart1.xml"]);
        crate::spreadsheet::evict_session(&model_id);
    }

    // ── Write-back rails: backup, conflict, refusals, consent ────────

    /// Backups live beside the model data: duckdb_root is `<dir>/duckdb`
    /// in these tests, so backups land at
    /// `<dir>/spreadsheet-backups/<model_id>`.
    fn backup_dir_for(dir: &Path, model_id: &str) -> PathBuf {
        dir.join("spreadsheet-backups").join(model_id)
    }

    fn backup_names(dir: &Path, model_id: &str) -> Vec<String> {
        let backup_dir = backup_dir_for(dir, model_id);
        if !backup_dir.is_dir() {
            return Vec::new();
        }
        let mut names: Vec<String> = std::fs::read_dir(&backup_dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn overwrite_backs_up_the_existing_file_and_rotation_keeps_the_last_ten() {
        let dir = tempfile::tempdir().unwrap();
        let source = write_source_package(dir.path(), "Data");
        let model_id = model_with_sheets(dir.path(), Some(source), vec![sheet_input("Data")]);

        // First export to a fresh path: nothing to back up.
        let export_path = dir.path().join("out.xlsx");
        export_model_xlsx(&model_id, None, &export_path, false).unwrap();
        assert!(
            backup_names(dir.path(), &model_id).is_empty(),
            "a create must not produce a backup"
        );

        // Overwriting our own export backs up the current bytes first,
        // under `<UTC timestamp>_<original filename>`.
        export_model_xlsx(&model_id, None, &export_path, false).unwrap();
        let names = backup_names(dir.path(), &model_id);
        assert_eq!(names.len(), 1, "one overwrite, one backup: {names:?}");
        assert!(
            names[0].ends_with("_out.xlsx"),
            "backup keeps the original filename: {names:?}"
        );

        // Rotation: 12 more overwrites must leave at most 10 backups.
        for _ in 0..12 {
            export_model_xlsx(&model_id, None, &export_path, false).unwrap();
        }
        assert_eq!(
            backup_names(dir.path(), &model_id).len(),
            10,
            "rotation prunes the oldest beyond 10"
        );
        assert!(
            backup_names(dir.path(), &model_id).contains(&names[0]),
            "the first backup, the file before GlassWork wrote to it, stays"
        );
    }

    #[test]
    fn backup_failure_aborts_the_export_and_leaves_the_target_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let source = write_source_package(dir.path(), "Data");
        let model_id = model_with_sheets(dir.path(), Some(source), vec![sheet_input("Data")]);
        let export_path = dir.path().join("out.xlsx");
        export_model_xlsx(&model_id, None, &export_path, false).unwrap();
        let bytes_before = std::fs::read(&export_path).unwrap();

        // A regular FILE where the backup root must go makes
        // create_dir_all fail — the backup cannot be written.
        std::fs::write(dir.path().join("spreadsheet-backups"), b"in the way").unwrap();

        let error = export_model_xlsx(&model_id, None, &export_path, false)
            .expect_err("a failed backup must abort the export");
        assert!(
            error.contains("Export aborted"),
            "abort must be explicit: {error}"
        );
        assert_eq!(
            std::fs::read(&export_path).unwrap(),
            bytes_before,
            "the existing file must not be overwritten without its backup"
        );
    }

    #[test]
    fn clean_write_back_and_self_overwrite_succeed_but_a_foreign_edit_refuses() {
        let dir = tempfile::tempdir().unwrap();
        let source = write_source_package(dir.path(), "Data");
        let source_path = Path::new(&source).to_path_buf();
        let model_id =
            model_with_sheets(dir.path(), Some(source.clone()), vec![sheet_input("Data")]);
        // One ledger op keeps this on the surgery write-back rails — a
        // zero-op model short-circuits to the unedited byte-copy.
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::SetCells {
                sheet_name: "Data".to_string(),
                cells: vec![SpreadsheetCellEdit {
                    cached_value_type: None,
                    cell_ref: "A9".to_string(),
                    value: Some(serde_json::json!(0.0)),
                    formula: None,
                    number_format: None,
                }],
            }],
        )
        .unwrap();

        // Clean write-back: the on-disk file still matches the import.
        let message = export_model_xlsx(&model_id, None, &source_path, false)
            .expect("unchanged source accepts the write-back");
        assert!(message.contains("Lossless in-place export"), "{message}");
        assert_eq!(
            backup_names(dir.path(), &model_id).len(),
            1,
            "the original was backed up before the overwrite"
        );

        // Self-overwrite: the on-disk file now matches our own export.
        export_model_xlsx(&model_id, None, &source_path, false)
            .expect("a prior export of this model is safe to overwrite");

        // Foreign edit: bytes that match neither the import nor any prior
        // export refuse with a teaching error and stay on disk.
        std::fs::write(&source_path, b"edited outside GlassWork").unwrap();
        let error = export_model_xlsx(&model_id, None, &source_path, false)
            .expect_err("a foreign edit must refuse the export");
        assert!(
            error.contains("changed on disk after import"),
            "teaching error names the conflict: {error}"
        );
        assert!(
            error.contains("source-1.xlsx"),
            "teaching error suggests a uniquified sibling: {error}"
        );
        assert_eq!(
            std::fs::read(&source_path).unwrap(),
            b"edited outside GlassWork",
            "the foreign edit must survive the refusal"
        );
    }

    #[test]
    fn missing_target_file_is_created_without_backup_or_conflict_checks() {
        let dir = tempfile::tempdir().unwrap();
        let model_id = model_with_sheets(dir.path(), None, vec![sheet_input("Data")]);
        let export_path = dir.path().join("nested").join("fresh.xlsx");
        export_model_xlsx(&model_id, None, &export_path, false)
            .expect("a missing file is simply written");
        assert!(export_path.is_file());
        assert!(backup_names(dir.path(), &model_id).is_empty());
    }

    #[test]
    fn source_bound_default_export_is_a_versioned_sibling_of_the_source() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("model.xlsx");
        std::fs::write(&source, b"original").unwrap();
        let source_str = source.to_string_lossy().into_owned();

        // First versioned copy: model_v02.xlsx (the original counts as v1).
        assert_eq!(
            versioned_default_export_path(&source_str, "xlsx"),
            dir.path().join("model_v02.xlsx")
        );

        // The next free version when siblings already exist.
        std::fs::write(dir.path().join("model_v02.xlsx"), b"v2").unwrap();
        assert_eq!(
            versioned_default_export_path(&source_str, "xlsx"),
            dir.path().join("model_v03.xlsx")
        );

        // A macro-enabled source keeps .xlsm.
        let macro_source = dir.path().join("macros.xlsm");
        std::fs::write(&macro_source, b"macros").unwrap();
        assert_eq!(
            versioned_default_export_path(&macro_source.to_string_lossy(), "xlsm"),
            dir.path().join("macros_v02.xlsm")
        );

        // A csv-format export of a workbook source versions the .csv name.
        assert_eq!(
            versioned_default_export_path(&source_str, "csv"),
            dir.path().join("model_v02.csv")
        );
    }

    #[test]
    fn csv_export_uses_the_requested_live_sheet() {
        let dir = tempfile::tempdir().unwrap();
        let mut first = sheet_input("First");
        first.rows[0][0] = "wrong sheet".to_string();
        let mut second = sheet_input("Daily rates");
        second.rows[0][0] = "selected sheet".to_string();
        let model_id = model_with_sheets(dir.path(), None, vec![first, second]);
        let export_path = dir.path().join("daily-rates.csv");

        let message = export_model_sheet_csv(&model_id, Some("Daily rates"), &export_path).unwrap();
        let csv = std::fs::read_to_string(&export_path).unwrap();
        assert!(message.contains("Daily rates"));
        assert!(csv.contains("selected sheet"));
        assert!(!csv.contains("wrong sheet"));

        crate::spreadsheet::evict_session(&model_id);
    }

    /// The export stopped at 2,000 rows and reported success, so saving a
    /// longer CSV over its source cut the user's file.
    #[test]
    fn csv_export_and_write_back_keep_every_row() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempfile::tempdir().unwrap();
        let source_path = dir.path().join("orders.csv");
        let mut source = (1..5_000)
            .map(|row| match row {
                100 => ",\n".to_string(),
                _ => format!("{row},Row {row}\n"),
            })
            .collect::<String>();
        source.push_str("5000,\"Last, \"\"quoted\"\" row\"\n");
        std::fs::write(&source_path, &source).unwrap();
        let model_id = crate::spreadsheet::import_spreadsheet_file_streaming(
            crate::spreadsheet::SpreadsheetFileImportRequest {
                model_root: dir.path(),
                path: &source_path,
                project_id: None,
                session_id: None,
                title: "Orders".into(),
            },
            &SpreadsheetOperationContext::default(),
        )
        .unwrap()
        .unwrap()
        .model_id;

        let export_path = dir.path().join("copy.csv");
        export_model_csv(&model_id, &export_path).unwrap();
        assert!(
            std::fs::read_to_string(&export_path).unwrap() == source,
            "a new CSV must hold all 5,000 rows unchanged"
        );

        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::SetCells {
                sheet_name: "orders".into(),
                cells: vec![SpreadsheetCellEdit {
                    cached_value_type: None,
                    cell_ref: "B5000".into(),
                    value: Some(json!("Edited, last")),
                    formula: None,
                    number_format: None,
                }],
            }],
        )
        .unwrap();
        export_model_csv(&model_id, &source_path).unwrap();
        let saved = std::fs::read_to_string(&source_path).unwrap();
        assert_eq!(saved.lines().count(), 5_000);
        assert_eq!(saved.lines().last(), Some("5000,\"Edited, last\""));

        // Only a caller that names a limit gets fewer rows.
        for (max_rows, expected) in [(None, 5_000), (Some(10), 10)] {
            let projection = spreadsheet_model::project_model(&model_id, max_rows).unwrap();
            assert_eq!(projection.sheets[0].rows.len(), expected);
        }

        crate::spreadsheet::evict_session(&model_id);
    }

    #[test]
    fn csv_export_keeps_blank_rows_and_cells_above_the_first_imported_row() {
        let dir = tempfile::tempdir().unwrap();
        let mut sheet = sheet_input("Data");
        sheet.start_row = Some(3);
        let model_id = model_with_sheets(dir.path(), None, vec![sheet]);
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::SetCells {
                sheet_name: "Data".into(),
                cells: [("A1", "Title"), ("C2500", "end")]
                    .into_iter()
                    .map(|(cell, value)| SpreadsheetCellEdit {
                        cached_value_type: None,
                        cell_ref: cell.into(),
                        value: Some(json!(value)),
                        formula: None,
                        number_format: None,
                    })
                    .collect(),
            }],
        )
        .unwrap();

        let export_path = dir.path().join("sparse.csv");
        export_model_csv(&model_id, &export_path).unwrap();
        let csv = std::fs::read_to_string(&export_path).unwrap();
        let lines = csv.lines().collect::<Vec<_>>();
        assert_eq!(lines.len(), 2_500);
        assert_eq!(lines[..4], ["Title,,", ",,", "a,10,", "b,20,"]);
        assert!(lines[4..2_499].iter().all(|line| *line == ",,"));
        assert_eq!(lines[2_499], ",,end");

        crate::spreadsheet::evict_session(&model_id);
    }

    #[test]
    fn truncated_model_refuses_write_back_to_its_source_path() {
        let dir = tempfile::tempdir().unwrap();
        let source = write_source_package(dir.path(), "Data");
        let source_path = Path::new(&source).to_path_buf();
        let model_id =
            model_with_sheets(dir.path(), Some(source.clone()), vec![sheet_input("Data")]);
        crate::storage::spreadsheet_model::mark_model_truncated(&model_id).unwrap();

        let error = export_model_xlsx(&model_id, None, &source_path, false)
            .expect_err("a truncated model must never overwrite its complete source");
        assert!(
            error.contains("truncated at import"),
            "teaching error explains the truncation: {error}"
        );
        assert_eq!(
            std::fs::read(&source_path).unwrap(),
            std::fs::read(&source).unwrap(),
            "the refused source must keep its bytes"
        );
        // One ledger op makes the elsewhere-export a real partial-view
        // surgery export — a zero-op truncated model copies the COMPLETE
        // original instead, which needs no caveat.
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::SetCells {
                sheet_name: "Data".to_string(),
                cells: vec![SpreadsheetCellEdit {
                    cached_value_type: None,
                    cell_ref: "A9".to_string(),
                    value: Some(serde_json::json!(0.0)),
                    formula: None,
                    number_format: None,
                }],
            }],
        )
        .unwrap();
        // Exporting the partial view elsewhere stays allowed — the default
        // versioned-sibling path takes this route — but the success message
        // must carry the honest truncation caveat.
        let message = export_model_xlsx(&model_id, None, &dir.path().join("partial.xlsx"), false)
            .expect("truncated models still export to new paths");
        assert!(
            message.contains("truncated at import"),
            "xlsx export to a new path warns about the partial view: {message}"
        );
        let csv_message = export_model_csv(&model_id, &dir.path().join("partial.csv"))
            .expect("truncated models still export csv to new paths");
        assert!(
            csv_message.contains("truncated at import"),
            "csv export to a new path warns about the partial view: {csv_message}"
        );
    }

    #[test]
    fn non_patchable_source_format_refuses_xlsx_write_back() {
        let dir = tempfile::tempdir().unwrap();
        let source_path = dir.path().join("data.ods");
        std::fs::write(&source_path, b"ods bytes").unwrap();
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let model_id = create_model(
            &dir.path().join("duckdb"),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "ODS model".to_string(),
                source_path: Some(source_path.to_string_lossy().into_owned()),
                format: "ods".to_string(),
                sheets: vec![sheet_input("Data")],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap()
        .model_id;

        let error = export_model_xlsx(&model_id, None, &source_path, false)
            .expect_err("an .ods source must not be replaced by a rebuilt zip");
        assert!(
            error.contains("cannot patch in place"),
            "teaching error explains the format gate: {error}"
        );
        assert!(
            error.contains("data-1.xlsx"),
            "teaching error suggests an xlsx sibling: {error}"
        );
        assert_eq!(
            std::fs::read(&source_path).unwrap(),
            b"ods bytes",
            "the original file must survive the refusal"
        );
        // Export-as-new stays available.
        export_model_xlsx(&model_id, None, &dir.path().join("data-copy.xlsx"), false)
            .expect("non-source paths still export");
    }

    /// FINDING regression (F1): the write-back format gate only guarded
    /// xlsx exports — {format:"csv", path:<source>.xlsx} wrote CSV bytes
    /// over the imported workbook original.
    #[test]
    fn csv_export_refuses_to_overwrite_a_workbook_source() {
        let dir = tempfile::tempdir().unwrap();
        let source = write_source_package(dir.path(), "Data");
        let source_path = Path::new(&source).to_path_buf();
        let bytes_before = std::fs::read(&source_path).unwrap();
        let model_id = model_with_sheets(dir.path(), Some(source), vec![sheet_input("Data")]);

        let error = export_model_csv(&model_id, &source_path)
            .expect_err("a values-only CSV must never replace a workbook source");
        assert!(
            error.contains("values-only CSV"),
            "teaching error names the format mismatch: {error}"
        );
        assert!(
            error.contains("source-1.csv"),
            "teaching error suggests a csv sibling: {error}"
        );
        assert_eq!(
            std::fs::read(&source_path).unwrap(),
            bytes_before,
            "the original workbook must be byte-identical after the refusal"
        );
        // Exporting the CSV to a proper .csv path stays allowed.
        export_model_csv(&model_id, &dir.path().join("values.csv"))
            .expect("csv exports to csv paths still work");
    }

    /// FINDING regression (F2): the rebuilt writer saved the target IN
    /// PLACE, so a mid-write failure corrupted the existing file even
    /// though the export errored. The write now goes to a sibling temp
    /// file renamed on full success. A failed render takes no backup
    /// (nothing was about to be replaced); a failure after the backup
    /// names it.
    #[test]
    fn failed_rebuilt_export_leaves_the_target_untouched_and_names_any_backup() {
        let dir = tempfile::tempdir().unwrap();
        // No source package: every export takes the rebuild path.
        let model_id = model_with_sheets(dir.path(), None, vec![sheet_input("Data")]);
        let export_path = dir.path().join("out.xlsx");
        export_model_xlsx(&model_id, None, &export_path, false).unwrap();
        let bytes_before = std::fs::read(&export_path).unwrap();

        let context = cancel_when_rendering();
        let error = export_model_xlsx_with_context(&model_id, None, &export_path, false, &context)
            .expect_err("cancellation before publication must fail the export");
        assert_eq!(
            std::fs::read(&export_path).unwrap(),
            bytes_before,
            "a failed export must leave the existing file byte-identical"
        );
        assert!(
            backup_names(dir.path(), &model_id).is_empty(),
            "a failed render takes no backup: {error}"
        );

        let error = export_model_artifact(
            &export_path,
            ModelExportRequest {
                model_id: &model_id,
                snapshot_id: None,
                sheet_name: None,
                format: "xlsx",
                confirm_rebuild: false,
            },
            ArtifactPublication::Replace,
            &SpreadsheetOperationContext::default(),
            |_| Err("publication refused".into()),
        )
        .expect_err("a refused publication must fail the export")
        .to_string();
        assert_eq!(std::fs::read(&export_path).unwrap(), bytes_before);
        assert!(
            error.contains("spreadsheet-backups"),
            "the failure must name the backup location: {error}"
        );
        assert!(
            error.contains("was not replaced"),
            "the failure must say the target survived: {error}"
        );

        export_model_xlsx(&model_id, None, &export_path, false)
            .expect("a subsequent uncancelled export succeeds");
        assert!(!std::fs::read_dir(dir.path()).unwrap().any(|entry| entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".glasswork-")));
    }

    /// FINDING regression (F2, CSV side): the CSV writer also wrote the
    /// target in place; a failure now leaves the original untouched, and a
    /// failed render takes no backup.
    #[test]
    fn failed_csv_export_leaves_the_target_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let source_path = dir.path().join("data.csv");
        std::fs::write(&source_path, "a,10\nb,20\n").unwrap();
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let model_id = create_model(
            &dir.path().join("duckdb"),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "CSV model".to_string(),
                source_path: Some(source_path.to_string_lossy().into_owned()),
                format: "csv".to_string(),
                sheets: vec![sheet_input("data")],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap()
        .model_id;

        let error =
            export_model_csv_with_context(&model_id, &source_path, &cancel_when_rendering())
                .expect_err("cancellation before publication must fail the export");
        assert!(
            backup_names(dir.path(), &model_id).is_empty(),
            "a failed render takes no backup: {error}"
        );
        assert_eq!(
            std::fs::read(&source_path).unwrap(),
            b"a,10\nb,20\n",
            "a failed CSV export must leave the original byte-identical"
        );
    }

    /// FINDING regression (F3): overwriting an unrelated pre-existing file
    /// used the write-back wording ("changed on disk after import ...
    /// re-import the file"), which teaches the wrong recovery for a target
    /// this model never produced.
    #[test]
    fn unrelated_existing_target_refuses_without_a_reimport_instruction() {
        let dir = tempfile::tempdir().unwrap();
        let source = write_source_package(dir.path(), "Data");
        let model_id = model_with_sheets(dir.path(), Some(source), vec![sheet_input("Data")]);
        let target = dir.path().join("other.xlsx");
        std::fs::write(&target, b"someone else's file").unwrap();

        let error = export_model_xlsx(&model_id, None, &target, false)
            .expect_err("an unrelated existing target must refuse");
        assert!(
            error.contains("not created by this spreadsheet model"),
            "refusal explains the target is foreign: {error}"
        );
        assert!(
            error.contains("other-1.xlsx"),
            "refusal suggests a uniquified sibling: {error}"
        );
        assert!(
            !error.contains("re-import") && !error.contains("changed on disk after import"),
            "the write-back wording must not leak onto foreign targets: {error}"
        );
        assert_eq!(
            std::fs::read(&target).unwrap(),
            b"someone else's file",
            "the foreign file must survive the refusal"
        );
    }

    #[test]
    fn csv_write_back_to_a_csv_source_is_allowed_with_backup() {
        let dir = tempfile::tempdir().unwrap();
        let source_path = dir.path().join("data.csv");
        std::fs::write(&source_path, "a,10\nb,20\n").unwrap();
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let model_id = create_model(
            &dir.path().join("duckdb"),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "CSV model".to_string(),
                source_path: Some(source_path.to_string_lossy().into_owned()),
                format: "csv".to_string(),
                sheets: vec![sheet_input("data")],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap()
        .model_id;

        export_model_csv(&model_id, &source_path).expect("csv write-back is allowed");
        assert_eq!(
            backup_names(dir.path(), &model_id).len(),
            1,
            "csv write-back backs the original up first"
        );
        // Self-overwrite of the csv export is allowed too.
        export_model_csv(&model_id, &source_path).expect("csv self-overwrite is allowed");
    }

    #[test]
    fn lossy_rebuild_over_the_imported_original_needs_confirmation_then_proceeds() {
        let dir = tempfile::tempdir().unwrap();
        // A real package plus a cell sparkline forces the alternate writer.
        let source_path = dir.path().join("model.xlsx");
        let mut workbook = Workbook::new();
        workbook
            .add_worksheet()
            .set_name("Model")
            .unwrap()
            .write_number(0, 0, 1.0)
            .unwrap();
        workbook.save(&source_path).unwrap();
        let original = std::fs::read(&source_path).unwrap();
        let model_id = model_with_sheets(
            dir.path(),
            Some(source_path.to_string_lossy().into_owned()),
            vec![sheet_input("Model")],
        );
        // One ledger op forces the surgery attempt — a zero-op model
        // copies the retained package verbatim (whatever its bytes are:
        // an unedited save is the file the user opened) with no consent
        // needed, because nothing can be lost.
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::SetCells {
                sheet_name: "Model".to_string(),
                cells: vec![SpreadsheetCellEdit {
                    cached_value_type: None,
                    cell_ref: "A9".to_string(),
                    value: Some(serde_json::json!(0.0)),
                    formula: None,
                    number_format: None,
                }],
            }],
        )
        .unwrap();

        add_cell_sparkline(&model_id);

        // First attempt: surgery cannot retain the new sparkline, and flattening the imported
        // original needs explicit consent.
        let error = export_model_xlsx(&model_id, None, &source_path, false)
            .expect_err("the first lossy write-back must ask for confirmation");
        assert!(
            error.contains("Needs confirmation")
                && error.contains("would replace the imported original"),
            "consent error names what the rebuild would do: {error}"
        );
        assert_eq!(
            std::fs::read(&source_path).unwrap(),
            original,
            "the original must be untouched until consent is given"
        );
        assert!(
            backup_names(dir.path(), &model_id).is_empty(),
            "a refused export takes no backup"
        );

        // Confirmed retry: the rebuild proceeds over the original (its
        // backup was taken before the write).
        let message = export_model_xlsx(&model_id, None, &source_path, true)
            .expect("the confirmed retry proceeds");
        assert!(message.contains("Rebuilt workbook"), "{message}");
        let bytes = std::fs::read(&source_path).unwrap();
        assert!(
            bytes.starts_with(b"PK"),
            "the rebuilt workbook replaced the original"
        );
        assert!(
            !backup_names(dir.path(), &model_id).is_empty(),
            "a backup of the original exists"
        );
        // A rebuild to a NON-source path never needs consent.
        export_model_xlsx(&model_id, None, &dir.path().join("elsewhere.xlsx"), false)
            .expect("rebuilds away from the source need no confirmation");
    }
    #[test]
    fn unrelated_surgery_fallback_cannot_discard_retained_data_tables() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("data-table.xlsx");
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet().set_name("Model").unwrap();
        sheet.write_number(0, 0, 1.0).unwrap();
        sheet.write_number(1, 0, 2.0).unwrap();
        workbook.save(&source).unwrap();
        let xml = {
            let mut archive = zip::ZipArchive::new(std::fs::File::open(&source).unwrap()).unwrap();
            crate::ooxml::zip_text(&mut archive, "xl/worksheets/sheet1.xml").unwrap()
                .replace("</sheetData>", "<row r=\"4\"><c r=\"A4\"><f t=\"dataTable\" ref=\"A4:B5\" dt2D=\"1\" r1=\"D2\" r2=\"D3\"/><v>10</v></c></row></sheetData>")
        };
        crate::ooxml::rewrite_zip_with_replacements(
            &source,
            &source,
            BTreeMap::from([("xl/worksheets/sheet1.xml".into(), xml.into_bytes())]),
        )
        .unwrap();
        let original = std::fs::read(&source).unwrap();
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let imported = crate::spreadsheet::import_spreadsheet_file_streaming(
            crate::spreadsheet::SpreadsheetFileImportRequest {
                model_root: &dir.path().join("models"),
                path: &source,
                project_id: None,
                session_id: None,
                title: "Retained data table".into(),
            },
            &SpreadsheetOperationContext::default(),
        )
        .unwrap()
        .unwrap();
        let legacy = create_model(
            &dir.path().join("legacy-models"),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Legacy table import without warning metadata".into(),
                source_path: Some(source.to_string_lossy().into_owned()),
                format: "xlsx".into(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Model".into(),
                    rows: vec![
                        vec!["1".into()],
                        vec!["2".into()],
                        vec![],
                        vec!["10".into()],
                    ],
                    formulas: BTreeMap::new(),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap();
        assert!(spreadsheet_model::model_import_warnings(&legacy.model_id)
            .unwrap()
            .is_empty());
        // A cell sparkline is supported by the rebuilt writer, but not by
        // package surgery. The unrelated fallback must not erase A4's table.
        for model_id in [&imported.model_id, &legacy.model_id] {
            let mut sparkline = add_chart_op("Model", "Model!$A$1:$A$2", "Model!$A$1:$A$2");
            if let SpreadsheetModelOperation::AddChart { spec, .. } = &mut sparkline {
                spec.placement = Some(SpreadsheetChartPlacement::Cell);
                spec.categories = None;
            }
            apply_operations(model_id, "user", vec![sparkline]).unwrap();
            let destination = dir.path().join("must-not-publish.xlsx");
            for (target, confirm) in [(&destination, false), (&destination, true), (&source, true)]
            {
                let error = export_model_xlsx(model_id, None, target, confirm)
                    .expect_err("a fallback must not silently remove an opaque data-table formula");
                assert!(error.contains("what-if data table"), "{error}");
                assert!(error.contains("conservative refusal"), "{error}");
                // The package scan, not a surgery refusal, found this table.
                assert!(error.contains("Surgery failed:"), "{error}");
                assert!(
                    !destination.exists(),
                    "failed export must not publish a new file"
                );
                assert_eq!(std::fs::read(&source).unwrap(), original);
            }
            crate::spreadsheet::evict_session(model_id);
        }
    }

    #[test]
    fn deleting_an_imported_chart_changes_saved_drawing_and_undo_restores_it() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("two-charts.xlsx");
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet().set_name("Results").unwrap();
        sheet.write_number(0, 0, 1.0).unwrap();
        sheet.write_number(1, 0, 2.0).unwrap();
        for column in [2, 12] {
            let mut chart = rust_xlsxwriter::Chart::new(rust_xlsxwriter::ChartType::Column);
            chart.add_series().set_values(("Results", 0, 0, 1, 0));
            sheet.insert_chart(0, column, &chart).unwrap();
        }
        workbook.save(&source).unwrap();
        let source_bytes = std::fs::read(&source).unwrap();
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let imported = crate::spreadsheet::import_spreadsheet_file_streaming(
            crate::spreadsheet::SpreadsheetFileImportRequest {
                model_root: &dir.path().join("models"),
                path: &source,
                project_id: None,
                session_id: None,
                title: "Delete retained chart".into(),
            },
            &SpreadsheetOperationContext::default(),
        )
        .unwrap()
        .unwrap();
        let charts = spreadsheet_model::list_model_charts(&imported.model_id).unwrap();
        assert_eq!(charts.len(), 2);
        // A cold ledger replay does not retain previous export ownership.
        // Use distinct targets so each check tests chart fidelity, not overwrite policy.
        let assert_export = |label: &str, expected: usize| {
            let output = dir.path().join(format!("{label}.xlsx"));
            let message = export_model_xlsx(&imported.model_id, None, &output, false).unwrap();
            assert!(message.contains("Lossless in-place export"), "{message}");
            let saved = super::super::xlsx_import::read_xlsx_workbook_features(&output).unwrap();
            assert_eq!(
                saved.charts.len(),
                expected,
                "saved drawing must match model chart deletion"
            );
            assert_eq!(std::fs::read(&source).unwrap(), source_bytes);
            if expected == 1 {
                assert_eq!(saved.charts[0].anchor_cell, charts[1].anchor_cell);
            }
            // Deletion keeps the chart part and removes its placement; the
            // integrity count must follow what a reader of the file sees.
            let integrity =
                crate::spreadsheet::package_integrity::inspect_workbook_integrity(&output)
                    .unwrap()
                    .summary();
            assert_eq!(integrity["chartCount"], expected, "{integrity}");
        };
        apply_operations(
            &imported.model_id,
            "user",
            vec![SpreadsheetModelOperation::DeleteChart {
                chart_id: charts[0].id.clone(),
            }],
        )
        .unwrap();
        assert_eq!(
            spreadsheet_model::list_model_charts(&imported.model_id)
                .unwrap()
                .len(),
            1
        );
        assert_export("deleted-first", 1);
        crate::spreadsheet::undo(&imported.model_id).unwrap();
        assert_export("undo", 2);
        crate::spreadsheet::redo(&imported.model_id).unwrap();
        crate::spreadsheet::evict_session(&imported.model_id);
        spreadsheet_model::restore_model_from_events(&imported.model_id, None).unwrap();
        assert_export("redo-cold-replay", 1);
        apply_operations(
            &imported.model_id,
            "user",
            vec![SpreadsheetModelOperation::DeleteChart {
                chart_id: charts[1].id.clone(),
            }],
        )
        .unwrap();
        assert_export("deleted-last", 0);
        crate::spreadsheet::evict_session(&imported.model_id);
    }

    #[test]
    fn moving_and_resizing_an_imported_chart_preserves_its_full_plot() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("secondary-axis.xlsx");
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet().set_name("Results").unwrap();
        for row in 0..4 {
            sheet.write_string(row, 0, format!("Q{}", row + 1)).unwrap();
            sheet.write_number(row, 1, 10.0 + row as f64).unwrap();
            sheet
                .write_number(row, 2, 0.1 + row as f64 / 100.0)
                .unwrap();
        }
        let mut columns = rust_xlsxwriter::Chart::new(rust_xlsxwriter::ChartType::Column);
        columns
            .add_series()
            .set_categories(("Results", 0, 0, 3, 0))
            .set_values(("Results", 0, 1, 3, 1));
        let mut lines = rust_xlsxwriter::Chart::new(rust_xlsxwriter::ChartType::Line);
        lines
            .add_series()
            .set_categories(("Results", 0, 0, 3, 0))
            .set_values(("Results", 0, 2, 3, 2))
            .set_secondary_axis(true);
        columns.combine(&lines);
        sheet.insert_chart(0, 4, &columns).unwrap();
        workbook.save(&source).unwrap();
        let original_plot = {
            let mut archive = zip::ZipArchive::new(std::fs::File::open(&source).unwrap()).unwrap();
            crate::ooxml::zip_text(&mut archive, "xl/charts/chart1.xml").unwrap()
        };
        assert_eq!(original_plot.matches("<c:valAx>").count(), 2);
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let imported = crate::spreadsheet::import_spreadsheet_file_streaming(
            crate::spreadsheet::SpreadsheetFileImportRequest {
                model_root: &dir.path().join("models"),
                path: &source,
                project_id: None,
                session_id: None,
                title: "Preserve secondary axis".into(),
            },
            &SpreadsheetOperationContext::default(),
        )
        .unwrap()
        .unwrap();
        let chart = crate::storage::spreadsheet_model::list_model_charts(&imported.model_id)
            .unwrap()
            .remove(0);
        // Cover both an omitted spec and an explicitly unchanged projection.
        for (index, spec) in [None, Some(chart.spec.clone())].into_iter().enumerate() {
            let width = 640.0 + index as f64 * 40.0;
            apply_operations(
                &imported.model_id,
                "user",
                vec![SpreadsheetModelOperation::UpdateChart {
                    chart_id: chart.id.clone(),
                    sheet_name: None,
                    anchor_cell: Some("F7".into()),
                    width: Some(width),
                    height: Some(350.0),
                    spec,
                }],
            )
            .unwrap();
            let output = dir.path().join(format!("moved-{index}.xlsx"));
            let message = export_model_xlsx(&imported.model_id, None, &output, false).unwrap();
            assert!(message.contains("Lossless in-place export"), "{message}");
            let mut archive = zip::ZipArchive::new(std::fs::File::open(&output).unwrap()).unwrap();
            assert_eq!(
                crate::ooxml::zip_text(&mut archive, "xl/charts/chart1.xml").unwrap(),
                original_plot
            );
            let drawing = crate::ooxml::zip_text(&mut archive, "xl/drawings/drawing1.xml").unwrap();
            assert_eq!(drawing.matches("<c:chart ").count(), 1);
            let reopened = super::super::xlsx_import::read_xlsx_workbook_features(&output).unwrap();
            assert_eq!(reopened.charts.len(), 1);
            assert_eq!(reopened.charts[0].anchor_cell, "F7");
            assert_eq!(reopened.charts[0].width_px, width);
            assert_eq!(reopened.charts[0].height_px, 350.0);
        }
        crate::spreadsheet::evict_session(&imported.model_id);
    }

    #[test]
    fn editing_an_imported_chart_replaces_its_part_and_anchor_without_duplicates() {
        use crate::spreadsheet::package_integrity::inspect_workbook_integrity;
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("native-charts.xlsx");
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet().set_name("Results").unwrap();
        for row in 0..4 {
            sheet.write_string(row, 0, format!("Q{}", row + 1)).unwrap();
            sheet.write_number(row, 1, 10.0 + row as f64).unwrap();
            sheet.write_number(row, 2, 5.0 + row as f64).unwrap();
        }
        for (column, anchor) in [(1, 4), (2, 12)] {
            let mut chart = rust_xlsxwriter::Chart::new(rust_xlsxwriter::ChartType::Column);
            chart
                .add_series()
                .set_categories(("Results", 0, 0, 2, 0))
                .set_values(("Results", 0, column, 2, column));
            sheet.insert_chart(0, anchor, &chart).unwrap();
        }
        workbook.save(&source).unwrap();
        let opaque = inject_extended_chart(&source);
        let untouched_chart = {
            let mut archive = zip::ZipArchive::new(std::fs::File::open(&source).unwrap()).unwrap();
            crate::ooxml::zip_text(&mut archive, "xl/charts/chart2.xml").unwrap()
        };
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let imported = crate::spreadsheet::import_spreadsheet_file_streaming(
            crate::spreadsheet::SpreadsheetFileImportRequest {
                model_root: &dir.path().join("models"),
                path: &source,
                project_id: None,
                session_id: None,
                title: "Charts".into(),
            },
            &SpreadsheetOperationContext::default(),
        )
        .unwrap()
        .unwrap();
        let charts =
            crate::storage::spreadsheet_model::list_model_charts(&imported.model_id).unwrap();
        assert_eq!(charts.len(), 2);
        let mut spec = charts[0].spec.clone();
        spec.title = Some("Four quarters".into());
        spec.categories = Some("Results!$A$1:$A$4".into());
        spec.series[0].values = "Results!$B$1:$B$4".into();
        apply_operations(
            &imported.model_id,
            "user",
            vec![SpreadsheetModelOperation::UpdateChart {
                chart_id: charts[0].id.clone(),
                sheet_name: None,
                anchor_cell: Some("F7".into()),
                width: Some(640.0),
                height: Some(350.0),
                spec: Some(spec),
            }],
        )
        .unwrap();
        let output = dir.path().join("edited-chart.xlsx");
        let message = export_model_xlsx(&imported.model_id, None, &output, false).unwrap();
        // A real chart edit redraws the chart, and the export says so.
        assert!(
            message.contains("Redrew 1 imported chart the edit changed (xl/charts/chart1.xml)"),
            "{message}"
        );
        let integrity = inspect_workbook_integrity(&output).unwrap().summary();
        assert_eq!(integrity["chartCount"], 2);
        assert_eq!(integrity["extendedChartCount"], 1);
        let reimported = super::super::xlsx_import::read_xlsx_workbook_features(&output).unwrap();
        assert_eq!(reimported.charts.len(), 2);
        let edited = reimported
            .charts
            .iter()
            .find(|chart| chart.spec.title.as_deref() == Some("Four quarters"))
            .unwrap();
        assert_eq!(edited.anchor_cell, "F7");
        assert_eq!(edited.spec.categories.as_deref(), Some("Results!$A$1:$A$4"));
        assert_eq!(edited.spec.series[0].values, "Results!$B$1:$B$4");
        assert_eq!(edited.width_px, 640.0);
        assert_eq!(edited.height_px, 350.0);
        assert_extended_chart_wired(&output, &opaque);
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&output).unwrap()).unwrap();
        assert_eq!(
            crate::ooxml::zip_text(&mut archive, "xl/charts/chart2.xml").unwrap(),
            untouched_chart
        );
        let drawing = crate::ooxml::zip_text(&mut archive, "xl/drawings/drawing1.xml").unwrap();
        assert_eq!(drawing.matches("<c:chart ").count(), 2);
        assert_eq!(drawing.matches("<xdr:cNvPr id=\"2\"").count(), 1);
        assert_eq!(drawing.matches("<xdr:cNvPr id=\"3\"").count(), 1);
        crate::spreadsheet::evict_session(&imported.model_id);
    }

    /// A retained package can disappear (cleared app data, a moved model
    /// directory). The rebuild must not then turn a what-if table into
    /// constants: the import recorded the table, so the export blocks.
    #[test]
    fn missing_retained_package_cannot_rebuild_away_a_data_table() {
        let dir = tempfile::tempdir().unwrap();
        let (_source, model_id) = import_data_table_workbook(dir.path());
        apply_operations(&model_id, "user", vec![set_number("Model", "F1", 5)]).unwrap();
        let package = spreadsheet_model::model_source_package(&model_id)
            .unwrap()
            .expect("the import retained its package");
        std::fs::remove_file(&package).unwrap();
        let destination = dir.path().join("rebuilt.xlsx");
        for confirm in [false, true] {
            let error = export_model_xlsx(&model_id, None, &destination, confirm)
                .expect_err("a missing package must not rebuild the table into constants");
            assert_eq!(
                error,
                super::super::date_system::DateSystemError::Unverified.to_string()
            );
            assert!(!destination.exists());
        }
        crate::spreadsheet::evict_session(&model_id);
    }

    /// Excel recalculates a data table's whole result range, so an edit to
    /// any non-anchor result cell would be overwritten on open while the
    /// export claimed to keep it. Publication blocks, naming cell and table.
    #[test]
    fn edits_inside_a_retained_data_table_range_block_publication() {
        let dir = tempfile::tempdir().unwrap();
        let (source, model_id) = import_data_table_workbook(dir.path());
        let original = std::fs::read(&source).unwrap();
        apply_operations(&model_id, "user", vec![set_number("Model", "B4", 99)]).unwrap();
        let destination = dir.path().join("must-not-publish.xlsx");
        for (target, confirm) in [(&destination, false), (&destination, true), (&source, true)] {
            let error = export_model_xlsx(&model_id, None, target, confirm).unwrap_err();
            assert!(
                error.contains("Export blocked to preserve the what-if data table at Model!A3"),
                "{error}"
            );
            assert!(error.contains("B4"), "{error}");
            assert!(!destination.exists());
            assert_eq!(std::fs::read(&source).unwrap(), original);
        }
        crate::spreadsheet::undo(&model_id).unwrap();
        let restored = dir.path().join("restored.xlsx");
        let message = export_model_xlsx(&model_id, None, &restored, false).unwrap();
        assert!(message.contains("Lossless in-place export"), "{message}");
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&restored).unwrap()).unwrap();
        let xml = crate::ooxml::zip_text(&mut archive, "xl/worksheets/sheet1.xml").unwrap();
        assert!(xml.contains("t=\"dataTable\" ref=\"A3:B4\""), "{xml}");
        crate::spreadsheet::evict_session(&model_id);
    }

    /// Imported chart ids are positional over the charts the reader could
    /// model. A reader that enumerates differently from import (a newly
    /// supported chart kind, a reordered anchor walk) would aim a delete at
    /// the neighbouring placement. The recorded origin is the check.
    #[test]
    fn imported_chart_origin_mismatch_refuses_to_patch_a_neighbouring_chart() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("radar-then-column.xlsx");
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet().set_name("Results").unwrap();
        sheet.write_number(0, 0, 1.0).unwrap();
        sheet.write_number(1, 0, 2.0).unwrap();
        for (column, kind) in [
            (2, rust_xlsxwriter::ChartType::Radar),
            (12, rust_xlsxwriter::ChartType::Column),
        ] {
            let mut chart = rust_xlsxwriter::Chart::new(kind);
            chart.add_series().set_values(("Results", 0, 0, 1, 0));
            sheet.insert_chart(0, column, &chart).unwrap();
        }
        workbook.save(&source).unwrap();
        let source_bytes = std::fs::read(&source).unwrap();
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let imported = crate::spreadsheet::import_spreadsheet_file_streaming(
            crate::spreadsheet::SpreadsheetFileImportRequest {
                model_root: &dir.path().join("models"),
                path: &source,
                project_id: None,
                session_id: None,
                title: "Chart identity".into(),
            },
            &SpreadsheetOperationContext::default(),
        )
        .unwrap()
        .unwrap();
        let model_id = imported.model_id;
        let charts = spreadsheet_model::list_model_charts(&model_id).unwrap();
        assert_eq!(charts.len(), 1, "the radar chart is not modeled");
        // Rewrite the recorded origin to the radar's placement: the same
        // disagreement a reader change would produce from the other side.
        crate::storage::db::with_db(|conn| {
            let payload: String = conn.query_row(
                "SELECT payload_json FROM spreadsheet_model_events
                 WHERE model_id = ?1 AND event_type = 'spreadsheet_model.imported'",
                [&model_id],
                |row| row.get(0),
            )?;
            let mut payload: Value = serde_json::from_str(&payload)?;
            let key = "glasswork.workbookFeatures.v1";
            let mut features: Value =
                serde_json::from_str(payload["importedMetadata"][key].as_str().unwrap())?;
            let origin = &mut features["charts"][0]["origin"];
            assert_eq!(origin["chartPart"], "xl/charts/chart2.xml", "{origin}");
            origin["chartPart"] = "xl/charts/chart1.xml".into();
            origin["relationshipId"] = "rId1".into();
            payload["importedMetadata"][key] = Value::String(features.to_string());
            conn.execute(
                "UPDATE spreadsheet_model_events SET payload_json = ?1
                 WHERE model_id = ?2 AND event_type = 'spreadsheet_model.imported'",
                rusqlite::params![payload.to_string(), model_id],
            )?;
            Ok(())
        })
        .unwrap();
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::DeleteChart {
                chart_id: charts[0].id.clone(),
            }],
        )
        .unwrap();
        let package = spreadsheet_model::model_source_package(&model_id)
            .unwrap()
            .unwrap();
        let patched = dir.path().join("patched.xlsx");
        let error = crate::spreadsheet::export_model_with_surgery(
            &model_id,
            Path::new(&package),
            &patched,
            &|| Ok(0),
        )
        .expect_err("surgery must not delete a placement it cannot identify")
        .to_string();
        assert!(error.contains("recorded origin"), "{error}");
        // The shared export path does not quietly patch either: writing back
        // needs rebuild consent, and the original stays untouched.
        let error = export_model_xlsx(&model_id, None, &source, false).unwrap_err();
        assert!(error.contains("Needs confirmation"), "{error}");
        assert_eq!(std::fs::read(&source).unwrap(), source_bytes);
        crate::spreadsheet::evict_session(&model_id);
    }

    /// Import `source` through the streaming path, which retains its
    /// package for surgery. Returns the model id.
    fn import_retained(dir: &Path, source: &Path) -> String {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        crate::spreadsheet::import_spreadsheet_file_streaming(
            crate::spreadsheet::SpreadsheetFileImportRequest {
                model_root: &dir.join("models"),
                path: source,
                project_id: None,
                session_id: None,
                title: "Retained".into(),
            },
            &SpreadsheetOperationContext::default(),
        )
        .unwrap()
        .unwrap()
        .model_id
    }

    /// Package surgery cannot write a cell sparkline, so this edit sends
    /// the next export down the rebuild path.
    fn add_cell_sparkline(model_id: &str) {
        let mut sparkline = add_chart_op("Model", "Model!$A$1:$A$2", "Model!$A$1:$A$2");
        if let SpreadsheetModelOperation::AddChart { spec, .. } = &mut sparkline {
            spec.placement = Some(SpreadsheetChartPlacement::Cell);
            spec.categories = None;
        }
        apply_operations(model_id, "user", vec![sparkline]).unwrap();
    }

    /// A rebuild that would drop retained parts of the user's workbook waits
    /// for consent even when it writes a NEW file: the user must see what the
    /// copy loses and say yes. The refusal writes nothing and backs nothing
    /// up; the confirmed export publishes and its receipt names the loss.
    #[test]
    fn rebuild_dropping_retained_parts_waits_for_consent_even_to_a_new_path() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("modern-chart.xlsx");
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet().set_name("Model").unwrap();
        sheet.write_number(0, 0, 1.0).unwrap();
        sheet.write_number(1, 0, 2.0).unwrap();
        let mut chart = rust_xlsxwriter::Chart::new(rust_xlsxwriter::ChartType::Column);
        chart.add_series().set_values(("Model", 0, 0, 1, 0));
        sheet.insert_chart(3, 3, &chart).unwrap();
        workbook.save(&source).unwrap();
        inject_extended_chart(&source);
        let model_id = import_retained(dir.path(), &source);
        // An unedited export is a byte copy of the original: a prior export
        // of this model, which a later export backs up before replacing.
        let copy = dir.path().join("copy.xlsx");
        export_model_xlsx(&model_id, None, &copy, false).unwrap();
        let prior = std::fs::read(&copy).unwrap();
        add_cell_sparkline(&model_id);

        let export = |confirm_rebuild| {
            export_model_artifact(
                &copy,
                ModelExportRequest {
                    model_id: &model_id,
                    snapshot_id: None,
                    sheet_name: None,
                    format: "xlsx",
                    confirm_rebuild,
                },
                ArtifactPublication::Replace,
                &SpreadsheetOperationContext::default(),
                |_| Ok(()),
            )
        };
        let Err(ModelExportError::NeedsRebuildConsent(consent)) = export(false) else {
            panic!("a rebuild that drops retained parts must wait for consent");
        };
        assert_eq!(consent.lost_features, ["1 chart"]);
        assert_eq!(consent.dropped_parts, ["xl/charts/chartEx1.xml"]);
        assert!(!consent.overwrites_original);
        assert!(
            consent.reason.contains("Cell sparklines"),
            "{}",
            consent.reason
        );
        let refusal = consent.to_string();
        assert!(refusal.contains("Needs confirmation"), "{refusal}");
        assert!(refusal.contains("not include: 1 chart."), "{refusal}");
        assert!(refusal.contains("Nothing was written"), "{refusal}");
        assert_eq!(std::fs::read(&copy).unwrap(), prior, "nothing was written");
        assert!(
            backup_names(dir.path(), &model_id).is_empty(),
            "a refused export takes no backup"
        );
        assert_eq!(
            std::fs::read(&source).unwrap(),
            std::fs::read(&copy).unwrap(),
            "the original is untouched"
        );

        let receipt = export(true).expect("the confirmed export publishes");
        assert!(
            receipt.message.contains("Rebuilt workbook"),
            "{}",
            receipt.message
        );
        assert!(
            receipt
                .dropped_parts
                .contains(&"xl/charts/chartEx1.xml".to_string()),
            "{:?}",
            receipt.dropped_parts
        );
        assert!(
            receipt.message.contains("does not include: 1 chart."),
            "{}",
            receipt.message
        );
        assert_ne!(std::fs::read(&copy).unwrap(), prior);
        assert_eq!(
            backup_names(dir.path(), &model_id).len(),
            1,
            "the replaced copy was backed up first"
        );
        crate::spreadsheet::evict_session(&model_id);
    }

    /// Consent is asked only when something would be lost: a rebuild of a
    /// retained workbook with no feature parts, to a new path, just runs.
    #[test]
    fn rebuild_that_loses_no_retained_part_needs_no_consent() {
        let dir = tempfile::tempdir().unwrap();
        let source = PathBuf::from(write_source_package(dir.path(), "Model"));
        let model_id = import_retained(dir.path(), &source);
        add_cell_sparkline(&model_id);
        let receipt = export_model_artifact(
            &dir.path().join("copy.xlsx"),
            ModelExportRequest {
                model_id: &model_id,
                snapshot_id: None,
                sheet_name: None,
                format: "xlsx",
                confirm_rebuild: false,
            },
            ArtifactPublication::Replace,
            &SpreadsheetOperationContext::default(),
            |_| Ok(()),
        )
        .expect("nothing to lose, nothing to ask");
        assert!(
            receipt.message.contains("Rebuilt workbook"),
            "{}",
            receipt.message
        );
        assert!(
            receipt.dropped_parts.is_empty(),
            "{:?}",
            receipt.dropped_parts
        );
        crate::spreadsheet::evict_session(&model_id);
    }

    /// Merges and validations sit inside worksheet parts, which a rebuild
    /// keeps by name: the loss is measured in the sheets, the export waits
    /// for consent that names it, and the confirmed receipt says it again.
    #[test]
    fn rebuild_that_loses_worksheet_content_waits_for_consent_that_names_it() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.xlsx");
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet().set_name("Model").unwrap();
        sheet
            .merge_range(0, 0, 0, 2, "Title", &Format::new())
            .unwrap();
        sheet
            .merge_range(1, 0, 1, 2, "Subtitle", &Format::new())
            .unwrap();
        sheet.write_number(3, 1, 10.0).unwrap();
        sheet
            .add_data_validation(
                3,
                1,
                3,
                1,
                &rust_xlsxwriter::DataValidation::new()
                    .allow_whole_number(rust_xlsxwriter::DataValidationRule::GreaterThan(0)),
            )
            .unwrap();
        workbook.save(&source).unwrap();
        let model_id = import_retained(dir.path(), &source);
        add_cell_sparkline(&model_id);
        let copy = dir.path().join("copy.xlsx");
        let export = |confirm_rebuild| {
            export_model_artifact(
                &copy,
                ModelExportRequest {
                    model_id: &model_id,
                    snapshot_id: None,
                    sheet_name: None,
                    format: "xlsx",
                    confirm_rebuild,
                },
                ArtifactPublication::Replace,
                &SpreadsheetOperationContext::default(),
                |_| Ok(()),
            )
        };
        let Err(ModelExportError::NeedsRebuildConsent(consent)) = export(false) else {
            panic!("a rebuild that drops merges and a validation must wait for consent");
        };
        assert_eq!(
            consent.lost_features,
            ["2 merged ranges", "1 data validation"]
        );
        assert!(
            consent.dropped_parts.is_empty(),
            "{:?}",
            consent.dropped_parts
        );
        assert!(!copy.exists(), "nothing is written before consent");
        let receipt = export(true).expect("the confirmed rebuild runs");
        assert!(
            receipt
                .message
                .contains("does not include: 2 merged ranges, 1 data validation."),
            "{}",
            receipt.message
        );
        crate::spreadsheet::evict_session(&model_id);
    }

    /// Links, a filter and sheet protection are worksheet content too. A
    /// rebuild that silently unprotected a sheet was the worst of these.
    #[test]
    fn rebuild_that_loses_links_a_filter_or_protection_waits_for_consent() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.xlsx");
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet().set_name("Model").unwrap();
        sheet.write_string(0, 0, "Name").unwrap();
        sheet.write_string(0, 1, "Value").unwrap();
        sheet.write_string(1, 0, "a").unwrap();
        sheet.write_number(1, 1, 10.0).unwrap();
        sheet.write_url(3, 0, "https://example.com").unwrap();
        sheet.autofilter(0, 0, 1, 1).unwrap();
        sheet.protect();
        workbook.save(&source).unwrap();
        let model_id = import_retained(dir.path(), &source);
        add_cell_sparkline(&model_id);
        let copy = dir.path().join("copy.xlsx");
        let Err(ModelExportError::NeedsRebuildConsent(consent)) = export_model_artifact(
            &copy,
            ModelExportRequest {
                model_id: &model_id,
                snapshot_id: None,
                sheet_name: None,
                format: "xlsx",
                confirm_rebuild: false,
            },
            ArtifactPublication::Replace,
            &SpreadsheetOperationContext::default(),
            |_| Ok(()),
        ) else {
            panic!("a rebuild that drops a link, a filter and protection must wait for consent");
        };
        assert_eq!(
            consent.lost_features,
            ["1 hyperlink", "1 filter", "1 protected sheet"]
        );
        assert!(!copy.exists(), "nothing is written before consent");
        crate::spreadsheet::evict_session(&model_id);
    }

    /// A workbook with one note of its own, plus the parts named here added
    /// to its package the way another application would have left them.
    fn import_with_own_note_and(dir: &Path, extra_parts: &[&str]) -> String {
        let source = dir.join("annotated.xlsx");
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet().set_name("Model").unwrap();
        sheet.write_number(0, 0, 1.0).unwrap();
        sheet.write_number(1, 0, 2.0).unwrap();
        sheet
            .insert_note(0, 0, &Note::new("checked with finance").set_author("Ann"))
            .unwrap();
        workbook.save(&source).unwrap();
        crate::ooxml::rewrite_zip_with_replacements(
            &source,
            &source,
            extra_parts
                .iter()
                .map(|part| (part.to_string(), b"<part/>".to_vec()))
                .collect(),
        )
        .unwrap();
        import_retained(dir, &source)
    }

    fn export_copy_after_rebuild_edit(
        dir: &Path,
        model_id: &str,
        confirm_rebuild: bool,
    ) -> Result<ModelExportReceipt, ModelExportError> {
        export_model_artifact(
            &dir.join("copy.xlsx"),
            ModelExportRequest {
                model_id,
                snapshot_id: None,
                sheet_name: None,
                format: "xlsx",
                confirm_rebuild,
            },
            ArtifactPublication::Replace,
            &SpreadsheetOperationContext::default(),
            |_| Ok(()),
        )
    }

    /// What a rebuild loses is measured against everything in the original
    /// that is not package structure, not against a list of known features:
    /// threaded comments, slicers, document properties and a part family no
    /// one has named yet all make the rebuild wait, and the prompt names
    /// them. A printer-driver blob is not the user's content and does not.
    #[test]
    fn rebuild_names_every_retained_part_it_drops_known_family_or_not() {
        let dir = tempfile::tempdir().unwrap();
        let model_id = import_with_own_note_and(
            dir.path(),
            &[
                "xl/threadedComments/threadedComment1.xml",
                "xl/persons/person.xml",
                "xl/slicers/slicer1.xml",
                "docProps/custom.xml",
                "xl/futureFeature/part1.xml",
                "xl/printerSettings/printerSettings1.bin",
            ],
        );
        add_cell_sparkline(&model_id);

        let Err(ModelExportError::NeedsRebuildConsent(consent)) =
            export_copy_after_rebuild_edit(dir.path(), &model_id, false)
        else {
            panic!("a rebuild that drops the user's comments and slicers must wait for consent");
        };
        assert_eq!(
            consent.lost_features,
            [
                "shapes and drawings",
                "comments and notes",
                "slicers",
                "custom document properties",
                "1 other workbook part",
            ]
        );
        assert_eq!(
            consent.dropped_parts,
            [
                "docProps/custom.xml",
                "xl/comments1.xml",
                "xl/drawings/vmlDrawing1.vml",
                "xl/futureFeature/part1.xml",
                "xl/persons/person.xml",
                "xl/slicers/slicer1.xml",
                "xl/threadedComments/threadedComment1.xml",
            ]
        );
        assert!(
            !dir.path().join("copy.xlsx").exists(),
            "nothing was written"
        );

        let receipt = export_copy_after_rebuild_edit(dir.path(), &model_id, true)
            .expect("the confirmed rebuild publishes");
        assert_eq!(receipt.dropped_parts, consent.dropped_parts);
        assert!(
            receipt.message.contains("comments and notes"),
            "{}",
            receipt.message
        );
        crate::spreadsheet::evict_session(&model_id);
    }

    /// The original's own note is lost in a rebuild even when GlassWork
    /// added a note of its own, which makes the rebuilt file carry a
    /// comments part of the same name: the name matching must not hide it.
    #[test]
    fn rebuild_reports_the_originals_notes_lost_beside_an_added_note() {
        let dir = tempfile::tempdir().unwrap();
        let model_id = import_with_own_note_and(dir.path(), &[]);
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::AddComment {
                sheet: "Model".to_string(),
                cell: "A2".to_string(),
                body: "added in GlassWork".to_string(),
                author: None,
            }],
        )
        .unwrap();
        add_cell_sparkline(&model_id);

        let Err(ModelExportError::NeedsRebuildConsent(consent)) =
            export_copy_after_rebuild_edit(dir.path(), &model_id, false)
        else {
            panic!("a rebuild that drops the original's note must wait for consent");
        };
        assert!(
            consent
                .dropped_parts
                .contains(&"xl/comments1.xml".to_string()),
            "{:?}",
            consent.dropped_parts
        );
        assert!(
            consent
                .lost_features
                .contains(&"comments and notes".to_string()),
            "{:?}",
            consent.lost_features
        );

        // The claim under test, checked in the file itself: the rebuilt
        // comments part holds the added note and not the original's.
        export_copy_after_rebuild_edit(dir.path(), &model_id, true).unwrap();
        let mut archive =
            zip::ZipArchive::new(std::fs::File::open(dir.path().join("copy.xlsx")).unwrap())
                .unwrap();
        let comments = crate::ooxml::zip_text(&mut archive, "xl/comments1.xml").unwrap();
        assert!(comments.contains("added in GlassWork"), "{comments}");
        assert!(!comments.contains("checked with finance"), "{comments}");
        crate::spreadsheet::evict_session(&model_id);
    }

    #[test]
    fn retained_table_header_edits_require_consistent_column_names() {
        use rust_xlsxwriter::{Table, TableColumn};

        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("table.xlsx");
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet().set_name("Model").unwrap();
        let columns = [
            TableColumn::new().set_header("Sales & fees"),
            TableColumn::new().set_header("Cost"),
        ];
        sheet
            .add_table(2, 2, 4, 3, &Table::new().set_columns(&columns))
            .unwrap();
        sheet.write_string(2, 5, "first body cell").unwrap();
        sheet
            .add_table(2, 5, 4, 6, &Table::new().set_header_row(false))
            .unwrap();
        workbook.save(&source).unwrap();

        let before = std::fs::read(&source).unwrap();
        let model_id = import_retained(dir.path(), &source);
        let edit = |cell: &str, value: &str| {
            apply_operations(
                &model_id,
                "user",
                vec![SpreadsheetModelOperation::SetCell {
                    sheet: "Model".into(),
                    cell: cell.into(),
                    value: Some(serde_json::json!(value)),
                    formula: None,
                }],
            )
            .unwrap();
        };
        let dest = dir.path().join("copy.xlsx");
        edit("C3", "Revenue");
        let err =
            export_copy(&model_id, &dest).expect_err("a mismatched table header must block export");
        assert!(
            err.to_string().contains("Excel table header at Model!C3"),
            "{err}"
        );
        assert!(!dest.exists());
        assert_eq!(std::fs::read(&source).unwrap(), before);

        // A later write restores the metadata's name. Writes in the body,
        // including the first row of a headerless table, remain safe.
        edit("C3", "Sales & fees");
        edit("C4", "Reviewed");
        edit("F3", "Headerless body");
        export_copy(&model_id, &dest).unwrap();
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&dest).unwrap()).unwrap();
        let table = crate::ooxml::zip_text(&mut archive, "xl/tables/table1.xml").unwrap();
        assert!(table.contains(r#"name="Sales &amp; fees""#));
        let mut wb = crate::spreadsheet::open_calamine_workbook(&dest).unwrap();
        let data = calamine::Reader::worksheet_range(&mut wb, "Model").unwrap();
        for (row, col, text) in [
            (2, 2, "Sales & fees"),
            (3, 2, "Reviewed"),
            (2, 5, "Headerless body"),
        ] {
            assert_eq!(
                data.get_value((row, col)),
                Some(&calamine::Data::String(text.into()))
            );
        }
        crate::spreadsheet::evict_session(&model_id);
    }

    /// Rows inserted on a sheet that holds an Excel table: surgery cannot
    /// move the table, so the export rebuilds, and that rebuild waits for
    /// consent even to a new path with nothing else to lose.
    #[test]
    fn table_on_a_shifted_sheet_needs_rebuild_consent() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("table.xlsx");
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet().set_name("Model").unwrap();
        sheet.write_string(0, 0, "Item").unwrap();
        sheet.write_string(0, 1, "Amount").unwrap();
        sheet.write_string(1, 0, "A").unwrap();
        sheet.write_number(1, 1, 1.0).unwrap();
        sheet.write_string(2, 0, "B").unwrap();
        sheet.write_number(2, 1, 2.0).unwrap();
        sheet
            .add_table(0, 0, 2, 1, &rust_xlsxwriter::Table::new())
            .unwrap();
        workbook.save(&source).unwrap();
        let model_id = import_retained(dir.path(), &source);
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::InsertRows {
                sheet_name: "Model".to_string(),
                row: 1,
                count: 1,
            }],
        )
        .unwrap();

        let copy = dir.path().join("copy.xlsx");
        let export = |confirm_rebuild| {
            export_model_artifact(
                &copy,
                ModelExportRequest {
                    model_id: &model_id,
                    snapshot_id: None,
                    sheet_name: None,
                    format: "xlsx",
                    confirm_rebuild,
                },
                ArtifactPublication::Replace,
                &SpreadsheetOperationContext::default(),
                |_| Ok(()),
            )
        };
        let Err(ModelExportError::NeedsRebuildConsent(consent)) = export(false) else {
            panic!("a table on a moved sheet must wait for rebuild consent");
        };
        assert!(consent.reason.contains("Excel table"), "{}", consent.reason);
        assert!(consent.reason.contains("'Model'"), "{}", consent.reason);
        assert_eq!(consent.dropped_parts, ["xl/tables/table1.xml"]);
        assert_eq!(consent.lost_features, ["1 table"]);
        assert!(!copy.exists(), "nothing was written");

        let receipt = export(true).expect("the confirmed rebuild publishes");
        assert!(
            receipt.message.contains("Rebuilt workbook"),
            "{}",
            receipt.message
        );
        assert_eq!(receipt.dropped_parts, consent.dropped_parts);
        assert!(receipt.kept_anchors.is_empty());
        crate::spreadsheet::evict_session(&model_id);
    }

    /// Copy an .xlsx with one part's text rewritten.
    fn rewrite_part(source: &Path, target: &Path, part: &str, edit: impl Fn(String) -> String) {
        use std::io::{Read, Write};
        let mut archive = zip::ZipArchive::new(std::fs::File::open(source).unwrap()).unwrap();
        let mut writer = zip::ZipWriter::new(std::fs::File::create(target).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index).unwrap();
            let name = entry.name().unwrap().into_owned();
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).unwrap();
            if name == part {
                bytes = edit(String::from_utf8(bytes).unwrap()).into_bytes();
            }
            writer.start_file(name, options).unwrap();
            writer.write_all(&bytes).unwrap();
        }
        writer.finish().unwrap();
    }

    fn insert_model_row(model_id: &str) {
        let insert = SpreadsheetModelOperation::InsertRows {
            sheet_name: "Model".to_string(),
            row: 1,
            count: 1,
        };
        apply_operations(model_id, "user", vec![insert]).unwrap();
    }

    fn export_copy(model_id: &str, copy: &Path) -> Result<ModelExportReceipt, ModelExportError> {
        export_model_artifact(
            copy,
            ModelExportRequest {
                model_id,
                snapshot_id: None,
                sheet_name: None,
                format: "xlsx",
                confirm_rebuild: false,
            },
            ArtifactPublication::Replace,
            &SpreadsheetOperationContext::default(),
            |_| Ok(()),
        )
    }

    /// A block with no feature part behind it (a sqref surgery cannot read;
    /// here the comma-separated kind some generators write) still waits for
    /// consent, and the consent names what the rebuild loses instead of an
    /// empty list.
    #[test]
    fn an_unreadable_range_on_a_shifted_sheet_names_what_the_rebuild_loses() {
        let dir = tempfile::tempdir().unwrap();
        let written = dir.path().join("written.xlsx");
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet().set_name("Model").unwrap();
        for row in 0..6u32 {
            sheet.write_number(row, 0, f64::from(row)).unwrap();
        }
        let above_two = rust_xlsxwriter::ConditionalFormatCell::new()
            .set_rule(rust_xlsxwriter::ConditionalFormatCellRule::GreaterThan(2))
            .set_format(Format::new().set_bold());
        sheet
            .add_conditional_format(1, 0, 4, 0, &above_two)
            .unwrap();
        workbook.save(&written).unwrap();
        let source = dir.path().join("comma sqref.xlsx");
        rewrite_part(&written, &source, "xl/worksheets/sheet1.xml", |xml| {
            assert!(xml.contains(r#"sqref="A2:A5""#), "{xml}");
            xml.replace(r#"sqref="A2:A5""#, r#"sqref="A2:A3,A5""#)
        });
        let model_id = import_retained(dir.path(), &source);
        insert_model_row(&model_id);

        let copy = dir.path().join("copy.xlsx");
        let Err(ModelExportError::NeedsRebuildConsent(consent)) = export_copy(&model_id, &copy)
        else {
            panic!("an unreadable range on a moved sheet must wait for rebuild consent");
        };
        assert!(
            consent.dropped_parts.is_empty(),
            "{:?}",
            consent.dropped_parts
        );
        assert_eq!(consent.lost_features, ["conditional formatting on 'Model'"]);
        assert!(consent.reason.contains("A2:A3,A5"), "{}", consent.reason);
        assert!(!copy.exists(), "nothing was written");
        crate::spreadsheet::evict_session(&model_id);
    }

    /// The receipt carries kept anchors as typed data, and the message is
    /// derived from them.
    #[test]
    fn a_kept_anchor_rides_the_receipt_as_typed_data() {
        use crate::spreadsheet::{KeptAnchor, KeptAnchorWarning};
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("kept.xlsx");
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet().set_name("Model").unwrap();
        for row in 0..6u32 {
            sheet.write_number(row, 0, f64::from(row)).unwrap();
        }
        let referencing = rust_xlsxwriter::ConditionalFormatFormula::new()
            .set_rule("=$A2>2")
            .set_format(Format::new().set_bold());
        sheet
            .add_conditional_format(1, 1, 4, 1, &referencing)
            .unwrap();
        workbook.save(&source).unwrap();
        let model_id = import_retained(dir.path(), &source);
        insert_model_row(&model_id);

        let receipt = export_copy(&model_id, &dir.path().join("copy.xlsx"))
            .unwrap_or_else(|error| panic!("surgery publishes: {error}"));
        let kept = KeptAnchorWarning {
            sheet: "Model".to_string(),
            anchor: KeptAnchor::ReferencingConditionalFormat,
            subject: "B2:B5".to_string(),
        };
        assert_eq!(receipt.kept_anchors, std::slice::from_ref(&kept));
        assert!(receipt.dropped_parts.is_empty());
        let message = &receipt.message;
        assert!(
            message.starts_with("In-place export with kept anchors"),
            "{message}"
        );
        assert!(message.contains(&kept.to_string()), "{message}");
        crate::spreadsheet::evict_session(&model_id);
    }

    /// The charts a live model row moves are the chart path's: after a row
    /// is inserted above a modeled column chart and a radar chart the model
    /// does not hold, only the radar chart is named, whether the column
    /// chart was kept or deleted in the session.
    #[test]
    fn only_charts_no_model_row_moves_are_kept_anchors() {
        use crate::spreadsheet::{KeptAnchor, KeptAnchorWarning};
        for delete_column_chart in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let source = dir.path().join("charts.xlsx");
            let mut workbook = Workbook::new();
            let sheet = workbook.add_worksheet().set_name("Model").unwrap();
            for row in 0..6u32 {
                sheet.write_number(row, 0, f64::from(row + 1)).unwrap();
            }
            let mut column = rust_xlsxwriter::Chart::new(rust_xlsxwriter::ChartType::Column);
            column.add_series().set_values("Model!$A$1:$A$6");
            sheet.insert_chart(1, 3, &column).unwrap();
            let mut radar = rust_xlsxwriter::Chart::new(rust_xlsxwriter::ChartType::Radar);
            radar.add_series().set_values("Model!$A$1:$A$6");
            sheet.insert_chart(20, 3, &radar).unwrap();
            workbook.save(&source).unwrap();
            let model_id = import_retained(dir.path(), &source);
            if delete_column_chart {
                let chart_id = crate::storage::spreadsheet_model::imported_chart_id(&model_id, 0);
                let delete = SpreadsheetModelOperation::DeleteChart { chart_id };
                apply_operations(&model_id, "user", vec![delete]).unwrap();
            }
            insert_model_row(&model_id);

            let receipt = export_copy(&model_id, &dir.path().join("copy.xlsx"))
                .unwrap_or_else(|error| panic!("surgery publishes: {error}"));
            let radar = KeptAnchorWarning {
                sheet: "Model".to_string(),
                anchor: KeptAnchor::UnmodeledChart,
                subject: "xl/charts/chart2.xml".to_string(),
            };
            assert_eq!(
                receipt.kept_anchors,
                std::slice::from_ref(&radar),
                "{}",
                receipt.message
            );
            crate::spreadsheet::evict_session(&model_id);
        }
    }

    /// However many anchors stay, the message counts each kind and names
    /// only the first few; the typed list carries every one.
    #[test]
    fn kept_anchor_message_counts_kinds_and_names_the_first_few() {
        use crate::spreadsheet::{KeptAnchor, KeptAnchorWarning};
        let warning = |anchor, subject: &str| KeptAnchorWarning {
            sheet: "Data".to_string(),
            anchor,
            subject: subject.to_string(),
        };
        let mut kept: Vec<KeptAnchorWarning> = (1..=10)
            .map(|row| warning(KeptAnchor::ReferencingConditionalFormat, &format!("E{row}")))
            .collect();
        kept.push(warning(KeptAnchor::DefinedName, "Rates"));
        let receipt = |kept: &[KeptAnchorWarning]| super::super::xlsx_surgery::SurgeryExport {
            kept_anchors: kept.to_vec(),
            ..Default::default()
        };
        let message = surgery_export_message(&receipt(&kept), "");
        assert!(
            message.starts_with("In-place export with kept anchors"),
            "{message}"
        );
        assert!(message.contains("11 retained item(s)"), "{message}");
        assert!(
            message.contains(
                "By kind: conditional formatting whose rules reference cells (10); a defined \
                 name, print area, or print titles (1)."
            ),
            "{message}"
        );
        assert!(message.contains("on 'Data' (E5)"), "{message}");
        assert!(
            !message.contains("(E6)") && !message.contains("Rates"),
            "{message}"
        );
        assert!(
            message.contains("6 more are listed in the export result's keptAnchors"),
            "{message}"
        );
        let few = surgery_export_message(&receipt(&kept[..2]), "");
        assert!(
            few.contains(
                "They are: conditional formatting whose rules reference cells on 'Data' (E1); \
                 conditional formatting whose rules reference cells on 'Data' (E2)."
            ),
            "{few}"
        );
    }

    /// A part the export repaired (an unbound prefix declared, raw control
    /// characters escaped) or rewrote for a deleted sheet is not
    /// byte-for-byte, and a truncated model's export lacks the rows the
    /// import cut: none is called lossless, and each says what happened.
    #[test]
    fn repairs_and_truncation_are_named_instead_of_lossless() {
        use super::super::xlsx_surgery::SurgeryExport;
        let honest = |message: &str| {
            message.starts_with("In-place export: patched")
                && !message.contains("Lossless")
                && !message.contains("byte-for-byte")
        };
        let prefix = surgery_export_message(
            &SurgeryExport {
                repaired_parts: vec!["xl/workbook.xml".into(), "xl/worksheets/sheet1.xml".into()],
                ..Default::default()
            },
            "",
        );
        assert!(honest(&prefix), "{prefix}");
        assert!(
            prefix.contains("Repaired 2 parts (xl/workbook.xml, xl/worksheets/sheet1.xml):"),
            "{prefix}"
        );
        let escaped = surgery_export_message(
            &SurgeryExport {
                escaped_parts: vec!["xl/sharedStrings.xml".into()],
                ..Default::default()
            },
            "",
        );
        assert!(honest(&escaped), "{escaped}");
        assert!(
            escaped.contains("Repaired 1 part (xl/sharedStrings.xml):"),
            "{escaped}"
        );
        let truncated = surgery_export_message(&SurgeryExport::default(), " Note: truncated.");
        assert!(honest(&truncated), "{truncated}");
        assert!(truncated.ends_with(" Note: truncated."), "{truncated}");
        let deleted = surgery_export_message(
            &SurgeryExport {
                deleted_sheet_references: vec!["xl/workbook.xml".into()],
                ..Default::default()
            },
            "",
        );
        assert!(honest(&deleted), "{deleted}");
        assert!(
            deleted.contains(
                "References to deleted sheets now read #REF!, as Excel writes them, in 1 part \
                 (xl/workbook.xml)."
            ),
            "{deleted}"
        );
    }

    /// The rebuild says how many cells and names now read #REF! and which
    /// formulas it wrote as they are, naming the first few.
    #[test]
    fn the_rebuild_note_counts_what_it_broke_and_kept() {
        assert_eq!(DeletedSheetText::default().note(), "");
        let cells: Vec<String> = (1..=7).map(|row| format!("Calc!A{row}")).collect();
        let text = DeletedSheetText {
            broken_cells: cells,
            broken_names: vec!["Rev".into()],
            kept: vec!["Calc!C1".into()],
        };
        assert_eq!(
            text.note(),
            " References to deleted sheets now read #REF!, as Excel writes them, in 7 cells \
             (Calc!A1, Calc!A2, Calc!A3, Calc!A4, Calc!A5, and 2 more) and 1 defined name \
             (Rev). Left 1 formula (Calc!C1) as written though each names a deleted sheet: a \
             later sheet holds its name, or a 3D reference ends on it. Check them in Excel."
        );
    }

    /// A redrawn imported chart or an added note the export could not write
    /// is never called lossless, kept anchors or not.
    #[test]
    fn redrawn_charts_and_unwritten_notes_are_named_instead_of_lossless() {
        use super::super::xlsx_surgery::{SurgeryExport, UnwrittenNote};
        let lossless = surgery_export_message(&SurgeryExport::default(), "");
        assert!(
            lossless.starts_with("Lossless in-place export"),
            "{lossless}"
        );
        let redrawn = surgery_export_message(
            &SurgeryExport {
                redrawn_charts: vec!["xl/charts/chart1.xml".into()],
                ..Default::default()
            },
            "",
        );
        assert!(redrawn.starts_with("In-place export: patched"), "{redrawn}");
        assert!(
            redrawn.contains("Redrew 1 imported chart the edit changed (xl/charts/chart1.xml)"),
            "{redrawn}"
        );
        let unwritten = surgery_export_message(
            &SurgeryExport {
                unwritten_notes: vec![UnwrittenNote {
                    sheet: "Noted".into(),
                    cell: "A1".into(),
                    reason: "the cell already has a note in the original workbook".into(),
                    cites_source: false,
                }],
                ..Default::default()
            },
            "",
        );
        assert!(
            unwritten.contains(
                "Did not write 1 added note(s): Noted!A1 (the cell already has a note in the \
                 original workbook)."
            ),
            "{unwritten}"
        );
    }
}
