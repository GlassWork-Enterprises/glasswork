//! Zip-surgery lossless export: patch the imported .xlsx/.xlsm package
//! instead of rewriting it.
//!
//! Rule: parse what we support, faithfully re-emit what we don't. Only
//! these parts are rewritten from model state:
//!
//! - `xl/worksheets/sheetN.xml` — `<sheetData>` is rebuilt from the model's
//!   cells; each surviving cell keeps its original style index (`s=`), cells
//!   the model no longer holds degrade to style-only placeholders (Excel's
//!   own delete-contents behavior). Structural ledger operations
//!   (insert/delete rows/cols) are replayed into per-sheet row/column
//!   mappings — undo/redo batches cancel against the batches they reverse
//!   instead of replaying — so original styles, row attributes, and `<col>`
//!   ranges land at their SHIFTED positions instead of their original
//!   coordinates. `<cols>` is kept verbatim unless the mapping moved a range
//!   or the model holds custom widths; model row-heights override the
//!   original `ht` row attribute. While no sheet's rows or columns moved,
//!   every other worksheet element is kept byte-for-byte. Once they moved,
//!   the `anchors` policy table splices the anchors after `<sheetData>`,
//!   one structural step at a time with Excel's range rules: merges,
//!   reference-free conditional formats and validations (whole-row/column
//!   ranges included), hyperlinks, and notes (their comments and VML parts)
//!   move with their cells. Anchors it cannot move safely (rules whose
//!   formulas reference cells, x14 extensions, filters, pivot tables, charts
//!   the model does not hold, pictures, …) and anchors elsewhere that point
//!   into a moved sheet (defined names and print ranges, other sheets' rules
//!   and hyperlink targets, pivot cache sources, control and shape cell
//!   links, table column formulas) stay as written and come back as typed
//!   warnings: the export message and the agent's export result name them;
//!   the Workbench save notice does not yet. An Excel table the move
//!   reaches (its ranges, or cells its column formulas name) or an
//!   unreadable range on a moved sheet blocks surgery, and the rebuild that
//!   follows names what it loses before asking for consent. A chart is the
//!   chart path's only when a live model row moves it.
//! - `xl/workbook.xml` + `xl/_rels/workbook.xml.rels` + `[Content_Types].xml`
//!   — sheet-set surgery: renamed sheets update their `<sheet>` name
//!   attribute (matched by ledger position, never by name), added sheets get
//!   a generated worksheet part wired in (fresh sheetId, rId, Override), and
//!   deleted sheets lose their part and all three wiring entries. `<sheets>`
//!   is emitted in the model's canonical order. `fullCalcOnLoad` is set so
//!   Excel recalculates caches we cannot refresh; `xl/calcChain.xml` (stale
//!   after any edit) is dropped along with its wiring. Package sheets the
//!   import skipped (GlassWork's own hidden provenance sheets, empty
//!   sheets) are GHOSTS: the model never tracked them, so they never seed
//!   the ledger replay — their parts and wiring pass through verbatim and
//!   their `<sheet>` entries keep their original tab position when the
//!   surviving order allows it (trailing the modeled ones otherwise). When
//!   the block is rewritten, `workbookView activeTab` is remapped with it.
//! - `xl/sharedStrings.xml` — stable-append when the package has one:
//!   the original entries always seed the table at their original
//!   indices (ghost `t="s"` cells stay valid, and a string change on one
//!   sheet never renumbers the others), new strings append at the tail,
//!   and unreferenced entries keep their slot. Packages without a string
//!   table get inline strings so no new parts are wired. A cell the ledger
//!   never wrote keeps its rich-text item (shared or inline), and all cell
//!   text is written with Excel's `_xHHHH_` escapes (`ooxml::escape_xstring`).
//! - `xl/styles.xml` — append-only: number formats the model added get a
//!   `numFmt`/`cellXf` appended, and model cell styles (font color, bold,
//!   fill, borders, alignment) get `font`/`fill`/`border` entries plus ONE
//!   composed `cellXf` per distinct combination (number format included,
//!   so style + format on one cell share a single xf); model alignment
//!   merges its axes over the original `<alignment>` attributes; existing
//!   entries are never removed or reordered, so untouched styling stays
//!   byte-identical.
//!
//! A native chart spec change replaces its retained chart part, unless
//! references are all it changed (cells moved, a sheet was renamed): those
//! are spliced into the part. Moving or resizing a chart changes only its
//! drawing anchor. A sheet rename rewrites every retained formula site that
//! names it (`renames`), a sheet delete writes those sites and the model's
//! formulas in Excel's `#REF!` form, and notes GlassWork added are written
//! beside the sheet's own (`notes`). A sheet added since import gets the model's names
//! scoped to it: a copy takes its source's, as in Excel. Unchanged
//! plots retain their original markup except for refreshed numeric source
//! points. Drawings and every other part — vbaProject.bin, media, pivot
//! caches, theme, docProps, customXml — are byte-copied; a moved sheet's
//! notes parts are the one exception, spliced as above.
//!
//! Ordinary surgery errors may fall back to the rebuilt-workbook writer
//! with disclosure. Known data-table preservation blockers stop publication:
//! rebuilding cannot recover their unmodeled formulas. An undone batch cancels out of the
//! replay entirely, so a band (or sheet) restored by undo keeps its
//! original styles and part as if the edit never happened.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::{Read, Write};
use std::path::Path;

use quick_xml::events::attributes::Attribute;
use quick_xml::events::Event;
use quick_xml::name::ResolveResult;
use quick_xml::{NsReader, Reader};
use serde_json::Value;

use crate::calc::ExcelFormulaSpelling;
use crate::ooxml::{escape_xml, escape_xstring, unescape_xstring};
use crate::spreadsheet::a1::{column_label_one_based, parse_a1_range, parse_cell_ref};
use crate::spreadsheet::ops::{
    SpreadsheetBorderEdge, SpreadsheetBorders, SpreadsheetModelOperation,
};
use crate::spreadsheet::xlsx_manifest::MovedSourceSheet;
use crate::storage::spreadsheet_grid::is_plain_number;
use crate::storage::spreadsheet_model::{
    get_model_record, imported_chart_id, imported_sheet_names, is_imported_chart_id,
    ledger_operation_batches, live_batch_sequences, model_array_ranges, model_imported_charts,
    model_named_ranges, open_duckdb, sheets_changed_since_import, SpreadsheetImportedChartOrigin,
    SpreadsheetLedgerBatch, SpreadsheetNamedRange, MODEL_NOTE_ROWS_SQL,
};

use super::deleted_sheets::DeletedSheets;

mod anchors;
mod chart_cache;
mod notes;
mod qualified;
use super::package_wiring::{self, Wiring};
use super::xlsx_import::ImportedCellXf;
mod renames;

pub(crate) use anchors::AnchorRemapBlocked;
pub use anchors::{KeptAnchor, KeptAnchorWarning};
pub use notes::UnwrittenNote;

type SurgeryResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Debug, thiserror::Error)]
#[error("Export blocked to preserve the Excel table header at {sheet}!{cell}. Undo the header edit or rename the column in Excel so its table definition and structured references update together.")]
pub(crate) struct TableHeaderEdit {
    sheet: String,
    cell: String,
}

/// Rebuilding from the calculation model would silently discard this
/// retained feature, so callers must not treat this as a rebuild fallback.
#[derive(Debug)]
pub(crate) struct DataTablePreservationError {
    sheet: String,
    cell: String,
    reason: String,
}

impl std::fmt::Display for DataTablePreservationError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "Export blocked to preserve the what-if data table at {}!{}: {}. Undo the conflicting edit or edit this table in Excel before importing it again; rebuilding cannot preserve this table.", self.sheet, self.cell, self.reason)
    }
}

impl std::error::Error for DataTablePreservationError {}

#[derive(Debug)]
pub(crate) enum DataTableRebuildError {
    Blocked(String),
    InspectionFailed(String),
}

/// The one owner of "may this export fall back to the rebuilt workbook?"
/// for what-if data tables, which a rebuild has no representation for.
/// A surgery that refused to break a table keeps its own reason. Otherwise
/// the retained package is inspected, because import warnings can be capped
/// or absent on legacy models; only when no package survives does the
/// import's recorded table count decide. This deliberately also refuses
/// after an intentional table replacement: callers must first save through
/// surgery and reimport that table-free file.
pub(crate) fn ensure_rebuild_preserves_data_tables(
    model_id: &str,
    retained_package: Option<&Path>,
    surgery_error: Option<&(dyn std::error::Error + Send + Sync + 'static)>,
) -> Result<(), DataTableRebuildError> {
    if let Some(refusal) =
        surgery_error.and_then(|error| error.downcast_ref::<DataTablePreservationError>())
    {
        return Err(DataTableRebuildError::Blocked(refusal.to_string()));
    }
    let surgery_note = surgery_error
        .map(|error| format!(" Surgery failed: {error}"))
        .unwrap_or_default();
    if let Some(package) = retained_package.filter(|package| package.is_file()) {
        return match retained_data_table(package) {
            Ok(None) => Ok(()),
            Ok(Some(blocker)) => Err(DataTableRebuildError::Blocked(format!(
                "{blocker}{surgery_note}"
            ))),
            Err(error) => Err(DataTableRebuildError::InspectionFailed(format!(
                "Could not inspect the retained workbook package for what-if data tables: \
                 {error}.{surgery_note}"
            ))),
        };
    }
    let recorded: usize = crate::storage::spreadsheet_model::model_import_warnings(model_id)
        .map_err(|error| {
            DataTableRebuildError::InspectionFailed(format!(
                "Could not read import calculation limitations: {error}"
            ))
        })?
        .iter()
        .map(|warning| match warning {
            crate::sheet_core::ops::SpreadsheetImportWarning::UncalculatedDataTables {
                formula_count,
                ..
            } => *formula_count,
            _ => 0,
        })
        .sum();
    if recorded > 0 {
        return Err(DataTableRebuildError::Blocked(format!(
            "Export blocked to preserve {recorded} what-if data table formula(s) recorded at \
             import: the retained copy of the imported workbook is missing, so this export \
             would rebuild the workbook, and rebuilding cannot preserve those tables. \
             Re-import the original workbook to export it through package surgery."
        )));
    }
    Ok(())
}

/// The first source data-table formula in a retained package, as the
/// refusal a rebuild must raise.
fn retained_data_table(source: &Path) -> SurgeryResult<Option<DataTablePreservationError>> {
    let file = std::fs::File::open(source)?;
    let mut archive = match zip::ZipArchive::new(file) {
        Ok(archive) => archive,
        // A legacy retained non-ZIP file contains no readable OOXML table;
        // retain the existing explicit rebuilt-workbook recovery for it.
        Err(zip::result::ZipError::InvalidArchive(_)) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let workbook = crate::ooxml::zip_text(&mut archive, "xl/workbook.xml")?;
    let rels = crate::ooxml::zip_text(&mut archive, "xl/_rels/workbook.xml.rels")?;
    let targets = parse_relationship_targets(&rels)?;
    for sheet in parse_workbook_sheets(&workbook)? {
        let target = targets
            .get(&sheet.relationship_id)
            .ok_or("Retained worksheet relationship is missing")?;
        let part = super::xlsx_import::resolve_workbook_target(target)?;
        let xml = crate::ooxml::zip_text(&mut archive, &part)?;
        let parsed = parse_original_sheet_data(&xml)?;
        if let Some((&(col, row), _)) = parsed
            .cells
            .iter()
            .find(|(_, cell)| cell.data_table_formula.is_some())
        {
            return Ok(Some(DataTablePreservationError {
                sheet: sheet.name,
                cell: cell_reference(col, row),
                reason: "the fallback rebuild cannot retain source data-table formulas. This conservative refusal also applies after an intentional table replacement; save through package surgery and reimport that table-free file first".into(),
            }));
        }
    }
    Ok(None)
}

const WORKSHEET_CONTENT_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml";
const WORKSHEET_RELATIONSHIP_TYPE: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet";
const SPREADSHEET_MAIN_XMLNS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const RELATIONSHIPS_XMLNS: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// Decoded, unescaped attribute value (quick-xml's `Attribute` exposes
/// only the raw bytes without a reader in hand).
fn attribute_value(attribute: &Attribute) -> SurgeryResult<String> {
    let raw = String::from_utf8_lossy(&attribute.value);
    Ok(quick_xml::escape::unescape(&raw)?.into_owned())
}

/// The engine's parse-failure marker: Excel cannot parse that formula text
/// either, so the cell exports as the literal formula text (same policy as
/// the rebuilt-workbook writer).
const ENGINE_PARSE_FAILURE: &str = "#ERROR!";

/// What an in-place export did besides patching cells.
#[derive(Debug, Default)]
pub struct SurgeryExport {
    /// Retained anchors left at their original coordinates after a
    /// structural edit (empty when every anchor moved with its cells).
    pub kept_anchors: Vec<KeptAnchorWarning>,
    /// Source sheets whose name, rows or columns changed: the export's
    /// manifest records them for `artifact_verify` (see `SourceStructure`).
    pub moved_sheets: Vec<MovedSourceSheet>,
    /// Parts whose undeclared relationships prefix, left by an earlier
    /// export, this export declared (see `ensure_replacements_well_formed`).
    pub repaired_parts: Vec<String>,
    /// Retained parts that held a character XML forbids, written raw by an
    /// earlier export or another app, now written as Excel's `_xHHHH_`
    /// escapes (see `escape_forbidden_characters`).
    pub escaped_parts: Vec<String>,
    /// Imported chart parts an edit changed beyond their ranges, redrawn
    /// from the model with GlassWork's chart styling.
    pub redrawn_charts: Vec<String>,
    /// Notes GlassWork added that this export could not write.
    pub unwritten_notes: Vec<UnwrittenNote>,
    /// Parts where a reference to a sheet deleted since import now reads
    /// `#REF!`, as Excel writes it; sorted.
    pub deleted_sheet_references: Vec<String>,
    /// Charts the model holds that this export could not write.
    pub unwritten_charts: Vec<super::xlsx_chart::UnwrittenChart>,
    /// Worksheets written from the model: the ones changed since import,
    /// and the ones added.
    pub written_worksheets: usize,
    /// Worksheets nothing changed since import, copied from the package
    /// byte for byte.
    pub kept_worksheets: usize,
}

/// Patch `source_package` with the model's current state and write the
/// result to `output`. Errors leave no usable output. Whether a failure may
/// fall back to a rebuild is decided by `ensure_rebuild_preserves_data_tables`;
/// an `AnchorRemapBlocked` failure needs the user's rebuild consent.
///
/// `reserved_bytes` answers what the caller will add to the package
/// afterwards (the manifest), unpacked: the export keeps untouched
/// worksheets whole only while the result still fits the size GlassWork
/// opens. It is asked only when a sheet could be kept, and before the
/// export holds any cells: measuring a large manifest is not free.
pub fn export_model_with_surgery(
    model_id: &str,
    source_package: &Path,
    output: &Path,
    reserved_bytes: &dyn Fn() -> SurgeryResult<u64>,
) -> SurgeryResult<SurgeryExport> {
    super::date_system::require_model(model_id)?;
    super::date_system::package(source_package)?.require_supported()?;
    // The sheets without their cells: which sheets need their cells is
    // known only once the ledger is replayed.
    let mut model_sheets = load_model_sheets(model_id)?;
    let batches = ledger_operation_batches(model_id)?;
    let (parts, escaped_parts) = read_package(source_package)?;
    let part_text = |name: &str| -> SurgeryResult<String> {
        let part = parts
            .iter()
            .find(|part| part.name == name)
            .ok_or_else(|| format!("Package part {name} is missing"))?;
        part.text()
    };
    let has_part = |name: &str| parts.iter().any(|part| part.name == name);

    let workbook_xml = part_text("xl/workbook.xml")?;
    let mut workbook_rels_xml = part_text("xl/_rels/workbook.xml.rels")?;
    let mut content_types_xml = part_text("[Content_Types].xml")?;
    let original_workbook_rels = workbook_rels_xml.clone();
    let original_content_types = content_types_xml.clone();

    let relationship_targets = parse_relationship_targets(&workbook_rels_xml)?;
    let mut package_sheets = parse_workbook_sheets(&workbook_xml)?;
    for sheet in &mut package_sheets {
        let target = relationship_targets
            .get(&sheet.relationship_id)
            .ok_or_else(|| {
                format!(
                    "Workbook relationship {} has no target",
                    sheet.relationship_id
                )
            })?;
        sheet.part_name = super::xlsx_import::resolve_workbook_target(target)?;
    }

    // Ghost sheets: package parts the import deliberately skipped
    // (GlassWork's own hidden provenance sheets, empty sheets), so the
    // model never tracked them. They must not seed the replay — every
    // recorded post state lists model sheets only, so seeding ghosts makes
    // the replay track more sheets than the ledger can vouch for and every
    // workbook re-imported from a GlassWork export falls back to the lossy
    // rebuild. Ghosts instead pass through verbatim. A missing or
    // pre-replay import event seeds every package sheet, as before.
    let (modeled, mut ghosts): (Vec<usize>, Vec<usize>) = match imported_sheet_names(model_id)? {
        Some(names) => {
            let names: HashSet<&str> = names.iter().map(String::as_str).collect();
            (0..package_sheets.len())
                .partition(|&index| names.contains(package_sheets[index].name.as_str()))
        }
        None => ((0..package_sheets.len()).collect(), Vec::new()),
    };
    // A model sheet whose current name equals a ghost's (say, a sheet added
    // as "GlassWork Sources") would wire a duplicate workbook entry — Excel
    // treats names as case-insensitively unique BEYOND ASCII ("RÉSUMÉ"
    // collides with "résumé"), hence the Unicode fold — so the ghost drops
    // and is cleaned up with the deleted sheets below.
    ghosts.retain(|&ghost| {
        let ghost_name = package_sheets[ghost].name.to_lowercase();
        model_sheets
            .iter()
            .all(|sheet| sheet.name.to_lowercase() != ghost_name)
    });

    // Replay the ledger's structural and sheet-set operations into per-sheet
    // mappings, then require replay and model to agree sheet-for-sheet.
    let modeled_names: Vec<String> = modeled
        .iter()
        .map(|&index| package_sheets[index].name.clone())
        .collect();
    let mut tracked = replay_sheet_tracking(&modeled_names, &batches)?;
    // The replay indexes origins into its seed list; the rest of the
    // surgery resolves origins against the FULL package sheet list.
    for entry in &mut tracked {
        entry.origin = entry.origin.map(|index| modeled[index]);
    }
    if tracked.len() != model_sheets.len() {
        return Err(format!(
            "Ledger replay diverged from the model: replay tracked {} sheet(s), the model holds {}",
            tracked.len(),
            model_sheets.len()
        )
        .into());
    }
    for (entry, sheet) in tracked.iter().zip(&model_sheets) {
        if entry.name != sheet.name && entry.id.as_deref() != Some(sheet.sheet_id.as_str()) {
            return Err(format!(
                "Ledger replay diverged from the model: replay has sheet '{}' where the model has '{}'",
                entry.name, sheet.name
            )
            .into());
        }
    }

    // A sheet nothing changed since import is not rebuilt: its part is
    // copied as the package holds it, so every cell, attribute and byte of
    // it survives, and its cells are never loaded. "Nothing changed" needs
    // the whole ledger to vouch for it: no batch, live or undone, moved
    // cells or changed the set of sheets (so sheet ids are the import's and
    // no retained text names something that moved), every batch recorded
    // its post state, no live batch named the sheet, and no event changed
    // one of its cells, widths or heights. Shared strings and styles only
    // append, so the indices its cells hold stay valid. A chart the model
    // draws reads its data from the loaded cells of any sheet, so a chart
    // batch rules the shortcut out too.
    //
    // A kept sheet is as large as the package wrote it, padding included,
    // where a rebuilt one drops its empty unstyled cells. A package already
    // near the size GlassWork opens (`DEFAULT_MAX_UNCOMPRESSED_ZIP_BYTES`)
    // would then save as a file it refuses to reopen, so such a package
    // has every sheet rebuilt.
    let stable_history = batches.iter().all(|batch| {
        !batch.post_sheets.is_empty()
            && !batch
                .operations
                .iter()
                .any(|operation| moves_cells_or_sheets(operation) || changes_chart(operation))
    });
    let unpacked_bytes: u64 = parts.iter().map(|part| part.size).sum();
    let limit = crate::spreadsheet::operation::DEFAULT_MAX_UNCOMPRESSED_ZIP_BYTES;
    let stable_history = stable_history
        && unpacked_bytes <= limit
        && unpacked_bytes.saturating_add(reserved_bytes()?) <= limit;
    let changed_sheets = if stable_history {
        sheets_changed_since_import(model_id)?
    } else {
        HashSet::new()
    };
    let kept_whole: Vec<bool> = tracked
        .iter()
        .zip(&model_sheets)
        .map(|(entry, sheet)| {
            stable_history
                && entry.origin.is_some()
                && !entry.touched
                && entry.tab_color_override.is_none()
                && entry.freeze_panes_override.is_none()
                && !changed_sheets.contains(&sheet.sheet_id)
        })
        .collect();
    load_model_cells(model_id, &mut model_sheets, &kept_whole)?;

    // Sheets whose rows or columns moved, by package and by current name:
    // their retained anchors must move too, or be named (see `anchors`).
    // Empty when nothing moved, and then nothing more is read or parsed.
    let mut moved_sheets = anchors::MovedSheets::new(
        package_sheets
            .iter()
            .map(|sheet| sheet.name.clone())
            .collect(),
    );
    // The same, renames included, for the manifest: where each source cell
    // now lives, so verifying the export against this package compares a
    // shifted cell with itself.
    let mut moved_source_sheets = Vec::new();
    for (entry, sheet) in tracked.iter().zip(&model_sheets) {
        let Some(origin) = entry.origin else {
            continue;
        };
        let original = &package_sheets[origin].name;
        let moved = !entry.maps.rows.is_identity() || !entry.maps.cols.is_identity();
        if moved || *original != sheet.name {
            moved_source_sheets.push(MovedSourceSheet {
                source: original.clone(),
                current: sheet.name.clone(),
                rows: entry.maps.rows.segment_record(),
                cols: entry.maps.cols.segment_record(),
            });
        }
        if moved {
            moved_sheets.push(original.clone(), sheet.name.clone(), entry.maps.clone());
        }
    }
    // Sheets renamed since import, by identity: every retained reference to
    // one follows the rename (see `renames`). A modeled package sheet deleted
    // since breaks every retained reference to it, as in Excel, even when a
    // sheet added later holds its name: retained text predates both.
    let deleted_sheets: Vec<String> = modeled
        .iter()
        .filter(|&&index| tracked.iter().all(|entry| entry.origin != Some(index)))
        .map(|&index| package_sheets[index].name.clone())
        .collect();
    let renames = renames::SheetRenames::new(
        tracked
            .iter()
            .zip(&model_sheets)
            .filter_map(|(entry, sheet)| {
                let original = &package_sheets[entry.origin?].name;
                (*original != sheet.name).then(|| (original.clone(), sheet.name.clone()))
            })
            .collect(),
        deleted_sheets,
    );
    let mut rewrites = renames::RewriteLog::default();
    // The model's own formulas name sheets by the name they had when they
    // were deleted (see `deleted_sheets`). Model sheets (by position) whose
    // formulas now read #REF!: their parts are logged once the parts are
    // known, below.
    let deleted_model_sheets = DeletedSheets::new(
        &batches,
        model_sheets.iter().map(|sheet| sheet.name.as_str()).chain(
            ghosts
                .iter()
                .map(|&ghost| package_sheets[ghost].name.as_str()),
        ),
    );
    let mut broken_sheets: HashSet<usize> = HashSet::new();
    for (index, sheet) in model_sheets.iter_mut().enumerate() {
        for cell in &mut sheet.cells {
            // An engine parse failure exports as its literal text.
            if cell.display == ENGINE_PARSE_FAILURE && cell.value_type.as_deref() == Some("e") {
                continue;
            }
            let Some(formula) = cell.formula.as_deref() else {
                continue;
            };
            let rewrite = deleted_model_sheets.rewrite(formula);
            let subject = format!("{}!{} ({formula})", sheet.name, cell.cell_ref);
            let kept = rewrite
                .kept
                .into_iter()
                .map(|gone| (gone, KeptAnchor::DeletedSheetReference))
                .chain(
                    rewrite
                        .reused
                        .into_iter()
                        .map(|reused| (reused, KeptAnchor::ReusedSheetName)),
                );
            for (named, anchor) in kept {
                rewrites.kept.push(KeptAnchorWarning {
                    sheet: named,
                    anchor,
                    subject: subject.clone(),
                });
            }
            if let Some(broken) = rewrite.formula {
                cell.formula = Some(broken);
                broken_sheets.insert(index);
            }
        }
    }
    // Anchors that point into a moved sheet from the workbook (defined
    // names, pivot cache sources, the series of charts the model does not
    // hold) or from a ghost sheet stay as written and are named. The charts
    // the model holds are the chart path's to move.
    let mut kept_anchors = Vec::new();
    let mut modeled_charts = Vec::new();
    if !moved_sheets.is_empty() {
        // A deleted sheet's charts stay behind as unreferenced parts: they
        // are nobody's to name.
        let deleted_sheet_parts: Vec<&str> = modeled
            .iter()
            .filter(|&&index| tracked.iter().all(|entry| entry.origin != Some(index)))
            .map(|&index| package_sheets[index].part_name.as_str())
            .collect();
        let deleted_charts =
            chart_parts_of_sheets(&parts, &deleted_sheet_parts).unwrap_or_else(|error| {
                // Disclosure only: an unreadable link names more charts, never fewer.
                tracing::warn!("Could not read a deleted sheet's charts: {error}");
                HashSet::new()
            });
        let chart_parts: Vec<String> = parts
            .iter()
            .map(|part| part.name.clone())
            .filter(|name| anchors::is_chart_part(name) && !deleted_charts.contains(name))
            .collect();
        // Which charts the chart path moves is the model's to say; with no
        // chart part in the package there is nothing to ask.
        if !chart_parts.is_empty() {
            modeled_charts = match chart_path_origins(model_id, source_package, &batches) {
                Ok(origins) => origins,
                Err(error) => {
                    // Disclosure only: knowing no model-held chart, every
                    // chart on a moved sheet is named instead of assumed moved.
                    tracing::warn!("Could not read the model's charts for anchor checks: {error}");
                    Vec::new()
                }
            };
        }
        let pivot_caches: Vec<String> = sheet_relationships(&parts, "xl/workbook.xml")?
            .into_iter()
            .filter(|(_, kind, _)| kind.ends_with("/pivotCacheDefinition"))
            .map(|(_, _, part)| part)
            .collect();
        kept_anchors = anchors::warn_workbook_anchors(&anchors::WorkbookAnchors {
            workbook_xml: &workbook_xml,
            moved_sheets: &moved_sheets,
            pivot_caches: &pivot_caches,
            chart_parts: &chart_parts,
            modeled_charts: &modeled_charts,
            read_part: &part_text,
        })?;
        let unmoved = SheetMaps::identity();
        for &ghost in &ghosts {
            let ghost_sheet = &package_sheets[ghost];
            let xml = part_text(&ghost_sheet.part_name)?;
            let relationships = sheet_relationships(&parts, &ghost_sheet.part_name)?;
            let warnings = anchors::warn_unmoved_sheet(
                &xml,
                &anchors::SheetAnchors {
                    sheet: &ghost_sheet.name,
                    maps: &unmoved,
                    moved_sheets: &moved_sheets,
                    relationships: &relationships,
                    modeled_charts: &modeled_charts,
                    read_part: &part_text,
                },
            )?;
            kept_anchors.extend(warnings);
        }
    }

    let styles_xml = part_text("xl/styles.xml")?;
    // One sheet's original data: its XML and the cells parsed from it.
    // Loaded for one sheet at a time and dropped after it, twice over (the
    // styled-key pass and the rebuild loop below). Holding every sheet's
    // at once cost a second copy of all worksheet XML plus a parsed entry
    // per cell, which on a large workbook was most of the export's memory.
    let load_original =
        |entry: &TrackedSheet| -> SurgeryResult<Option<(String, OriginalSheetData)>> {
            let Some(package_index) = entry.origin else {
                return Ok(None);
            };
            let xml = part_text(&package_sheets[package_index].part_name)?;
            let mut parsed = parse_original_sheet_data(&xml)?;
            // Data-table formulas have no expression body to import into
            // the calculation model. Keep their original OOXML only while
            // the anchor was not explicitly overwritten by the ledger. A
            // write to any other cell of the result range would survive
            // only until Excel recalculates the table, so it blocks.
            for (&(col, row), cell) in &mut parsed.cells {
                let wrote = entry.wrote_position(col as usize, row as usize);
                cell.keeps_style = !wrote && !entry.restyled_position(col as usize, row as usize);
                if wrote {
                    cell.data_table_formula = None;
                    cell.keeps_string_item = false;
                } else if let Some(formula) = &mut cell.data_table_formula {
                    let reference = &cell_reference(col, row);
                    if let Some(written) = entry.written_table_cell(formula, reference) {
                        return Err(DataTablePreservationError {
                            sheet: entry.name.clone(),
                            cell: reference.clone(),
                            reason: format!(
                                "{written} was edited inside the table's result range, \
                             which Excel recalculates as a whole and would overwrite"
                            ),
                        }
                        .into());
                    }
                    if !entry.maps.rows.is_identity() || !entry.maps.cols.is_identity() {
                        *formula = remap_data_table_formula(formula, reference, &entry.maps)
                            .map_err(|reason| DataTablePreservationError {
                                sheet: entry.name.clone(),
                                cell: reference.clone(),
                                reason,
                            })?
                            .into();
                    }
                }
            }
            Ok(Some((xml, parsed)))
        };
    // What the import read from each cellXf: a cell whose model style and
    // number format still equal it keeps its original index, so an edit
    // elsewhere appends nothing to the styles part. A styles part the
    // import could not read gives no baseline, and every modeled aspect is
    // then composed as an edit.
    let theme_xml = has_part("xl/theme/theme1.xml")
        .then(|| part_text("xl/theme/theme1.xml"))
        .transpose()?;
    let imported_xfs = super::xlsx_import::imported_cell_xfs(&styles_xml, theme_xml.as_deref())
        .unwrap_or_else(|error| {
            tracing::warn!(target: "spreadsheet", "no imported style baseline: {error}");
            Vec::new()
        });
    // Number-format-only cells the package never styled take a plain xf;
    // every other restyled cell gets a composed xf that carries its number
    // format too.
    let mut format_codes: BTreeSet<String> = BTreeSet::new();
    let mut styled_keys: BTreeSet<StyledXfKey> = BTreeSet::new();
    for ((sheet, entry), kept) in model_sheets.iter().zip(&tracked).zip(&kept_whole) {
        if *kept {
            continue;
        }
        // The styled-key collection must know each cell's ORIGINAL xf
        // index so the composed xf inherits the aspects the model does not
        // override.
        let original = load_original(entry)?;
        for cell in &sheet.cells {
            let original_cell = original
                .as_ref()
                .and_then(|(_, data)| original_cell_for(data, &entry.maps, cell.row, cell.col));
            if kept_style(original_cell).is_some() {
                continue;
            }
            match cell.style_choice(original_cell.and_then(original_xf_index), &imported_xfs) {
                StyleChoice::Original => {}
                StyleChoice::Format(code) => {
                    format_codes.insert(code);
                }
                StyleChoice::Composed(key) => {
                    styled_keys.insert(*key);
                }
            }
        }
    }
    let mut style_plan = plan_styles(&styles_xml, &format_codes, &styled_keys)?;
    style_plan.imported_xfs = imported_xfs;

    let mut shared_strings = SharedStrings::new(has_part("xl/sharedStrings.xml"));
    // Stable-append policy (SL2 diff-churn finding): the table ALWAYS
    // seeds from the original part, so every original entry keeps its
    // index forever. Ghost parts survive byte-for-byte and their t="s"
    // cells stay valid, and — the churn fix — a string-membership change
    // on one sheet never renumbers any other sheet's indices: before
    // this, the table rebuilt in first-use walk order, so one new string
    // shifted every later first-use and rewrote every downstream sheet
    // (2,316 reference rewrites on one donated-corpus edit). New strings
    // append at the tail; entries nothing references any more keep their
    // slot — dead entries are cheaper than a workbook-wide renumber, and
    // Excel compacts the table on its own next save.
    if shared_strings.enabled {
        shared_strings.seed_from_original(&part_text("xl/sharedStrings.xml")?)?;
    }
    let mut replacements: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut removals: Vec<String> = Vec::new();

    // Allocation state for sheets added since import.
    let mut next_part_number = next_worksheet_part_number(&parts);
    let mut next_sheet_id = package_sheets
        .iter()
        .filter_map(|sheet| attribute(&sheet.attrs, "sheetId")?.parse::<u32>().ok())
        .max()
        .unwrap_or(0)
        + 1;
    let mut next_relationship_number = relationship_targets
        .keys()
        .filter_map(|id| id.strip_prefix("rId")?.parse::<u32>().ok())
        .max()
        .unwrap_or(0)
        + 1;

    // The <sheets> entries in the model's canonical order: surviving
    // originals keep their element (visibility state included) with the
    // name updated; added sheets get fresh wiring. `sheet_part_names` is
    // kept parallel to `model_sheets` for the chart injection below.
    let mut modeled_elements: Vec<String> = Vec::new();
    let mut sheet_part_names: Vec<String> = Vec::new();
    let mut repaired_kept_sheets = 0;
    for (index, (entry, sheet)) in tracked.iter().zip(&model_sheets).enumerate() {
        match entry.origin {
            Some(package_index) if kept_whole[index] => {
                let package_sheet = &package_sheets[package_index];
                // An earlier export may have left `r` unbound in a sheet no
                // edit touches: it goes through the gate below so the gate
                // heals it, and is then no longer the package's bytes.
                let xml = part_text(&package_sheet.part_name)?;
                if leaves_relationships_prefix_unbound(&xml)? {
                    replacements.insert(package_sheet.part_name.clone(), xml.into_bytes());
                    repaired_kept_sheets += 1;
                }
                modeled_elements.push(serialize_sheet_element(&package_sheet.attrs, &sheet.name));
                sheet_part_names.push(package_sheet.part_name.clone());
            }
            Some(package_index) => {
                let package_sheet = &package_sheets[package_index];
                let loaded = load_original(entry)?;
                let (original_xml, original) =
                    loaded.as_ref().expect("a sheet with an origin has a part");
                // Retained anchors follow their cells (see `anchors`); with
                // no moved sheet anywhere this parses nothing.
                let remapped = if moved_sheets.is_empty() {
                    anchors::RemappedAnchors::default()
                } else {
                    let relationships = sheet_relationships(&parts, &package_sheet.part_name)?;
                    anchors::remap_sheet_anchors(
                        original_xml,
                        &anchors::SheetAnchors {
                            sheet: &sheet.name,
                            maps: &entry.maps,
                            moved_sheets: &moved_sheets,
                            relationships: &relationships,
                            modeled_charts: &modeled_charts,
                            read_part: &part_text,
                        },
                    )?
                };
                // Structural remapping above already refuses a move through a
                // retained table. Its remaining header coordinates are stable.
                if !entry.cell_write_ranges.is_empty() && original_xml.contains("tableParts") {
                    for (_, kind, part) in sheet_relationships(&parts, &package_sheet.part_name)? {
                        if kind.ends_with("/table") {
                            check_table_header_edits(&part_text(&part)?, entry, sheet)?;
                        }
                    }
                }
                kept_anchors.extend(remapped.warnings);
                for (part_name, xml) in remapped.parts {
                    replacements.insert(part_name, xml.into_bytes());
                }
                // Only the retained tail is renamed: the model wrote
                // `<sheetData>` with current names already.
                let part = package_sheet.part_name.as_str();
                let tail = match remapped.tail {
                    Some(tail) => Some(
                        renames
                            .rename_part(part, &tail, &mut rewrites)?
                            .unwrap_or(tail),
                    ),
                    None => renames.rename_part(
                        part,
                        split_sheet_data(original_xml)?.1,
                        &mut rewrites,
                    )?,
                };
                if broken_sheets.contains(&index) {
                    rewrites.broken_parts.insert(part.to_string());
                }
                let rebuilt = rebuild_sheet_xml(
                    original_xml,
                    tail.as_deref(),
                    original,
                    sheet,
                    &entry.maps,
                    &style_plan,
                    &mut shared_strings,
                )?;
                let rebuilt = match &entry.tab_color_override {
                    Some(color) => set_worksheet_tab_color(&rebuilt, color.as_deref())?,
                    None => rebuilt,
                };
                let rebuilt = match entry.freeze_panes_override {
                    Some((rows, columns)) => set_worksheet_freeze_panes(&rebuilt, rows, columns)?,
                    None => rebuilt,
                };
                replacements.insert(package_sheet.part_name.clone(), rebuilt.into_bytes());
                modeled_elements.push(serialize_sheet_element(&package_sheet.attrs, &sheet.name));
                sheet_part_names.push(package_sheet.part_name.clone());
            }
            None => {
                let part_name = format!("xl/worksheets/sheet{next_part_number}.xml");
                next_part_number += 1;
                let relationship_id = format!("rId{next_relationship_number}");
                next_relationship_number += 1;
                let sheet_id = next_sheet_id;
                next_sheet_id += 1;
                if broken_sheets.contains(&index) {
                    rewrites.broken_parts.insert(part_name.clone());
                }
                let part = build_worksheet_part(sheet, &style_plan, &mut shared_strings)?;
                let color = entry
                    .tab_color_override
                    .as_ref()
                    .unwrap_or(&sheet.tab_color);
                let part = set_worksheet_tab_color(&part, color.as_deref())?;
                let (rows, columns) = sheet.freeze_panes;
                let part = if rows > 0 || columns > 0 {
                    set_worksheet_freeze_panes(&part, rows, columns)?
                } else {
                    part
                };
                content_types_xml = package_wiring::append(&content_types_xml, Wiring::ContentTypes,
                    &format!(
                        "<Override PartName=\"/{part_name}\" ContentType=\"{WORKSHEET_CONTENT_TYPE}\"/>"
                    ),
                )?;
                let target = part_name.strip_prefix("xl/").unwrap_or(&part_name);
                workbook_rels_xml = package_wiring::append(&workbook_rels_xml, Wiring::Relationships,
                    &format!(
                        "<Relationship Id=\"{relationship_id}\" Type=\"{WORKSHEET_RELATIONSHIP_TYPE}\" Target=\"{target}\"/>"
                    ),
                )?;
                // The prefix is declared on the element itself: openpyxl
                // binds `r` per <sheet>, not on the workbook root, and an
                // unbound `r:id` makes every reader reject the package.
                modeled_elements.push(format!(
                    "<sheet name=\"{}\" sheetId=\"{sheet_id}\" r:id=\"{relationship_id}\" \
                     xmlns:r=\"{RELATIONSHIPS_XMLNS}\"/>",
                    escape_xml(&sheet.name)
                ));
                sheet_part_names.push(part_name.clone());
                replacements.insert(part_name, part.into_bytes());
            }
        }
    }

    // Ghost <sheet> elements ride along verbatim (visibility state
    // included), each at its ORIGINAL package position whenever the
    // surviving modeled order allows it — so a pure cell edit keeps the
    // whole <sheets> block byte-identical instead of silently moving a
    // mid-package ghost to the tab-order end. A ghost whose neighbors
    // moved or vanished trails the modeled entries instead.
    let mut sheets_entries: Vec<(String, Option<usize>)> = Vec::new();
    {
        let ghost_element = |ghost: usize| {
            format!(
                "<sheet{}/>",
                serialize_attributes(&package_sheets[ghost].attrs)
            )
        };
        let mut pending_ghosts = ghosts.iter().copied().peekable();
        for (element, entry) in modeled_elements.into_iter().zip(&tracked) {
            if let Some(origin) = entry.origin {
                while pending_ghosts.peek().is_some_and(|&ghost| ghost < origin) {
                    let ghost = pending_ghosts.next().expect("peeked ghost");
                    sheets_entries.push((ghost_element(ghost), Some(ghost)));
                }
            }
            sheets_entries.push((element, entry.origin));
        }
        for ghost in pending_ghosts {
            sheets_entries.push((ghost_element(ghost), Some(ghost)));
        }
    }

    // Deleted sheets: drop the part (plus its own rels part) and unwire all
    // three package entries. Ghosts count as claimed — their parts and
    // wiring survive untouched.
    let claimed: HashSet<usize> = tracked
        .iter()
        .filter_map(|entry| entry.origin)
        .chain(ghosts.iter().copied())
        .collect();
    for (package_index, package_sheet) in package_sheets.iter().enumerate() {
        if claimed.contains(&package_index) {
            continue;
        }
        removals.push(package_sheet.part_name.clone());
        if let Some(rels_part) = part_rels_name(&package_sheet.part_name) {
            if has_part(&rels_part) {
                removals.push(rels_part);
            }
        }
        content_types_xml =
            package_wiring::remove(&content_types_xml, Wiring::ContentTypes, |entry| {
                entry.overrides(&package_sheet.part_name)
            })?;
        workbook_rels_xml =
            package_wiring::remove(&workbook_rels_xml, Wiring::Relationships, |entry| {
                entry.attr("Id") == Some(package_sheet.relationship_id.as_str())
            })?;
    }

    // workbook.xml <sheets> is rewritten only when the set, order, or a
    // name changed; the untouched case (mid-package ghosts included) keeps
    // the block byte-identical.
    let final_origins: Vec<Option<usize>> =
        sheets_entries.iter().map(|(_, origin)| *origin).collect();
    let sheet_wiring_changed = final_origins.len() != package_sheets.len()
        || final_origins
            .iter()
            .enumerate()
            .any(|(position, origin)| *origin != Some(position))
        || tracked.iter().zip(&model_sheets).any(|(entry, sheet)| {
            entry
                .origin
                .is_some_and(|index| package_sheets[index].name != sheet.name)
        });
    let mut updated_workbook = workbook_xml.clone();
    if sheet_wiring_changed {
        let elements: String = sheets_entries
            .iter()
            .map(|(element, _)| element.as_str())
            .collect();
        updated_workbook = replace_sheets_block(&updated_workbook, &elements)?;
        // Sheet-scoped defined names bind by INDEX into the <sheets> order;
        // the rewritten order invalidates every localSheetId. Ghosts get
        // their rewritten positions so names scoped to them survive.
        let index_remap: HashMap<usize, usize> = final_origins
            .iter()
            .enumerate()
            .filter_map(|(new_index, origin)| origin.map(|old_index| (old_index, new_index)))
            .collect();
        updated_workbook = remap_defined_names(&updated_workbook, &index_remap)?;
        // The saved active tab indexes the same order; without a remap the
        // saved selection can land on the wrong (even hidden) sheet.
        updated_workbook = remap_active_tab(&updated_workbook, &index_remap)?;
    }

    // Retained parts that name sheets in formula text follow renames: the
    // defined names, each ghost sheet whole, and every chart, pivot cache,
    // table, control and drawing part (in their current text, after any
    // anchor remap). Before the chart path, which reads them. A deleted
    // sheet's own parts (its drawing and charts) stay behind with nothing
    // showing them, so they keep their bytes and go unreported.
    if !renames.is_empty() {
        if let Some(renamed) =
            renames.rename_part("xl/workbook.xml", &updated_workbook, &mut rewrites)?
        {
            updated_workbook = renamed;
        }
        let removed_sheets: Vec<&str> = package_sheets
            .iter()
            .enumerate()
            .filter(|(index, _)| !claimed.contains(index))
            .map(|(_, sheet)| sheet.part_name.as_str())
            .collect();
        let orphaned = orphaned_parts(&parts, &removed_sheets).unwrap_or_else(|error| {
            // Disclosure only: an unreadable link rewrites and names more
            // parts, never fewer.
            tracing::warn!("Could not read a deleted sheet's parts: {error}");
            HashSet::new()
        });
        let ghost_parts = ghosts
            .iter()
            .map(|&ghost| package_sheets[ghost].part_name.as_str());
        let retained: Vec<&str> = parts
            .iter()
            .map(|part| part.name.as_str())
            .filter(|name| renames::carries_formulas(name) && !orphaned.contains(*name))
            .chain(ghost_parts)
            .collect();
        for name in retained {
            let xml = current_package_text(name, &parts, &replacements)?;
            if let Some(renamed) = renames.rename_optional_part(name, &xml, &mut rewrites) {
                replacements.insert(name.to_string(), renamed.into_bytes());
            }
        }
    }
    kept_anchors.append(&mut rewrites.kept);

    // A sheet added since import has no retained names, but a copy takes
    // its source's names, as in Excel, and the model's values use them.
    // They go in after the rename pass, which rewrites retained text: the
    // model's text already names the current sheets.
    let mut added_sheets = tracked
        .iter()
        .zip(&model_sheets)
        .filter(|(entry, _)| entry.origin.is_none())
        .map(|(_, sheet)| sheet.name.as_str());
    let added_positions: Vec<(usize, &str)> = sheets_entries
        .iter()
        .enumerate()
        .filter(|(_, (_, origin))| origin.is_none())
        .filter_map(|(position, _)| Some((position, added_sheets.next()?)))
        .collect();
    if !moved_sheets.is_empty() || !added_positions.is_empty() {
        let names = model_named_ranges(model_id)?;
        if !moved_sheets.is_empty() {
            let moved: HashSet<_> = moved_source_sheets
                .iter()
                .map(|s| s.current.to_lowercase())
                .collect();
            updated_workbook =
                sync_structural_names(&updated_workbook, &names, &moved, &mut kept_anchors)?;
        }
        if !added_positions.is_empty() {
            updated_workbook =
                add_scoped_defined_names(&updated_workbook, &names, &added_positions)?;
        }
    }

    if let Some(updated) = shared_strings.updated_xml() {
        replacements.insert("xl/sharedStrings.xml".to_string(), updated.into_bytes());
    }
    if let Some(updated_styles) = style_plan.updated_styles_xml {
        replacements.insert("xl/styles.xml".to_string(), updated_styles.into_bytes());
    }

    // Any surgery export invalidates cached calculation state we do not
    // rewrite (unsupported chart caches, cells outside the model): make Excel
    // recalculate on open, and drop the now-stale calc chain entirely.
    updated_workbook = set_full_calc_on_load(&updated_workbook);
    if has_part("xl/calcChain.xml") {
        removals.push("xl/calcChain.xml".to_string());
        // Its registrations go with it, under whichever prefix the wiring
        // parts are written with; nothing else in them moves.
        content_types_xml =
            package_wiring::remove(&content_types_xml, Wiring::ContentTypes, |entry| {
                entry.overrides("xl/calcChain.xml")
            })?;
        workbook_rels_xml =
            package_wiring::remove(&workbook_rels_xml, Wiring::Relationships, |entry| {
                entry
                    .attr("Target")
                    .is_some_and(|target| target.ends_with("calcChain.xml"))
            })?;
    }
    // Charts render in a donor workbook and their parts graft into the
    // package. Any injection error propagates, sending the caller to the
    // rebuilt-workbook fallback — never a partially wired package.
    let charts = inject_charts(
        model_id,
        source_package,
        &batches,
        &model_sheets,
        &sheet_part_names,
        &parts,
        &renames,
        &mut replacements,
        &mut content_types_xml,
    )?;
    // Excel refreshes caches when it opens a workbook. Previewers may only
    // read the stored points, so keep them current in the delivered file.
    for part in parts
        .iter()
        .filter(|part| anchors::is_chart_part(&part.name))
    {
        let xml = current_package_text(&part.name, &parts, &replacements)?;
        if let Some(refreshed) = chart_cache::refresh(&xml, &model_sheets, &tracked)? {
            replacements.insert(part.name.clone(), refreshed.into_bytes());
        }
    }
    // A spliced chart's formulas its spec does not model stay as written:
    // the ones naming moved cells are named, as for unmodeled charts.
    for (part, formula) in &charts.kept_formulas {
        for sheet in moved_sheets.stale_targets(formula) {
            kept_anchors.push(KeptAnchorWarning {
                sheet,
                anchor: KeptAnchor::UnmodeledChart,
                subject: format!("{part} ({formula})"),
            });
        }
    }
    // Notes GlassWork added go beside the sheets' own (see `notes`).
    let note_sheets: Vec<notes::SheetNotes<'_>> = model_sheets
        .iter()
        .zip(&sheet_part_names)
        .map(|(sheet, part)| notes::SheetNotes {
            sheet: &sheet.name,
            part,
            notes: &sheet.notes,
        })
        .collect();
    let unwritten_notes = notes::write_model_notes(
        &note_sheets,
        &parts,
        &mut replacements,
        &mut content_types_xml,
    )?;

    // An earlier export may have left `r` unbound in a workbook part no
    // edit touches; it goes through the gate below so the gate heals it.
    if updated_workbook != workbook_xml
        || first_unbound_prefix(&workbook_xml)?.as_deref() == Some("r")
    {
        replacements.insert("xl/workbook.xml".to_string(), updated_workbook.into_bytes());
    }
    if content_types_xml != original_content_types {
        replacements.insert(
            "[Content_Types].xml".to_string(),
            content_types_xml.into_bytes(),
        );
    }
    if workbook_rels_xml != original_workbook_rels {
        replacements.insert(
            "xl/_rels/workbook.xml.rels".to_string(),
            workbook_rels_xml.into_bytes(),
        );
    }

    let repaired_parts = ensure_replacements_well_formed(&mut replacements)?;
    write_package(output, &parts, replacements, &removals)?;
    kept_anchors.sort();
    kept_anchors.dedup();
    Ok(SurgeryExport {
        kept_anchors,
        moved_sheets: moved_source_sheets,
        repaired_parts,
        escaped_parts,
        redrawn_charts: charts.redrawn,
        unwritten_notes,
        deleted_sheet_references: rewrites.broken_parts.into_iter().collect(),
        unwritten_charts: charts.unwritten,
        written_worksheets: kept_whole.iter().filter(|kept| !**kept).count() + repaired_kept_sheets,
        kept_worksheets: kept_whole.iter().filter(|kept| **kept).count() + ghosts.len()
            - repaired_kept_sheets,
    })
}

/// Write every character XML 1.0 forbids in an XML part as Excel's
/// `_xHHHH_` escape, and say whether the part held one.
/// An earlier GlassWork export or another app may have written them raw;
/// Excel, LibreOffice and openpyxl refuse such a part, and surgery keeps
/// original string items and untouched parts byte for byte. Healing the
/// source leaves the gate (`ensure_replacements_well_formed`) to refuse
/// only what this export itself wrote. A part that is not UTF-8 is left.
fn escape_forbidden_characters(name: &str, bytes: &mut Vec<u8>) -> bool {
    if !is_xml_part_name(name) {
        return false;
    }
    let Ok(xml) = std::str::from_utf8(bytes) else {
        return false;
    };
    if xml.chars().all(crate::ooxml::is_xml_char) {
        return false;
    }
    let healed: String = xml
        .chars()
        .map(|character| {
            if crate::ooxml::is_xml_char(character) {
                character.to_string()
            } else {
                format!("_x{:04X}_", u32::from(character))
            }
        })
        .collect();
    *bytes = healed.into_bytes();
    true
}

/// Whether a package part holds XML text: `.xml`, `.rels`, and VML drawings.
fn is_xml_part_name(name: &str) -> bool {
    name.ends_with(".xml") || name.ends_with(".rels") || name.ends_with(".vml")
}

/// Every patched XML part must bind each prefix it uses. An unbound `r:id`
/// is exactly what Excel, LibreOffice and openpyxl reject, and the two
/// post-commit checks in `export.rs` read with plain readers that never
/// notice, so the error is raised here and sends the export to the
/// rebuild fallback instead of committing a corrupt package.
///
/// One case is healed instead: `r` unbound in the workbook or a worksheet,
/// which exports before 2026-10-05 wrote on the `<sheet>` and `<drawing>`
/// they inserted into openpyxl-style packages. Those `r:id`s always meant
/// the relationships namespace, so the part's root declares it. Returns the
/// healed parts, which the export message names.
///
/// A character XML 1.0 forbids (quick-xml reads one without complaint, and
/// LibreOffice then drops the cell) refuses the export the same way: the
/// source parts were escaped up front (`escape_forbidden_characters`) and
/// every cell-text writer escapes them, so one here is a writer's bug.
fn ensure_replacements_well_formed(
    replacements: &mut BTreeMap<String, Vec<u8>>,
) -> SurgeryResult<Vec<String>> {
    let mut healed_parts = Vec::new();
    for (name, bytes) in replacements.iter_mut() {
        // VML is lenient XML (Excel writes unclosed `<br>`): not parsed here.
        if !(name.ends_with(".xml") || name.ends_with(".rels")) {
            continue;
        }
        let xml = std::str::from_utf8(bytes)
            .map_err(|error| format!("Patched part {name} is not UTF-8: {error}"))?;
        if let Some(character) = xml.chars().find(|c| !crate::ooxml::is_xml_char(*c)) {
            return Err(format!(
                "Patched part {name} is not well-formed: character U+{:04X} is not allowed in XML",
                u32::from(character)
            )
            .into());
        }
        // A writer that adds an unprefixed element to a part that binds its
        // namespace to a prefix leaves it in no namespace: refuse the patch
        // rather than ship an element readers skip.
        if let Some(element) = qualified::first_unqualified_element(xml)? {
            return Err(format!(
                "Patched part {name} is not well-formed: <{element}> is in no namespace"
            )
            .into());
        }
        let Some(mut prefix) = first_unbound_prefix(xml)? else {
            continue;
        };
        let heals = name == "xl/workbook.xml" || name.starts_with("xl/worksheets/");
        if prefix == "r" && heals {
            let healed = declare_on_root(xml, "r", RELATIONSHIPS_XMLNS)?;
            match first_unbound_prefix(&healed)? {
                None => {
                    *bytes = healed.into_bytes();
                    healed_parts.push(name.clone());
                    continue;
                }
                Some(other) => prefix = other,
            }
        }
        return Err(format!(
            "Patched part {name} is not well-formed: prefix {prefix} is not declared"
        )
        .into());
    }
    Ok(healed_parts)
}

/// Whether a part uses the `r` prefix without declaring it. A root that
/// declares it binds it for the whole part, which settles nearly every
/// part without reading past its first tag.
fn leaves_relationships_prefix_unbound(xml: &str) -> SurgeryResult<bool> {
    let root = xml
        .match_indices('<')
        .map(|(at, _)| &xml[at..])
        .find(|tag| !tag.starts_with("<?") && !tag.starts_with("<!"))
        .and_then(|tag| tag.split('>').next())
        .unwrap_or("");
    if root.contains("xmlns:r=") {
        return Ok(false);
    }
    Ok(first_unbound_prefix(xml)?.as_deref() == Some("r"))
}

/// `xml` with `xmlns:{prefix}="{namespace}"` added to its root start tag.
fn declare_on_root(xml: &str, prefix: &str, namespace: &str) -> SurgeryResult<String> {
    // The reader's positions do not count a leading byte-order mark.
    let (bom, body) = match xml.strip_prefix('\u{FEFF}') {
        Some(body) => ("\u{FEFF}", body),
        None => ("", xml),
    };
    let mut reader = Reader::from_str(body);
    loop {
        let start = usize::try_from(reader.buffer_position())
            .map_err(|_| "XML part is too large to address")?;
        match reader.read_event()? {
            Event::Start(root) | Event::Empty(root) => {
                let name_end = start + 1 + root.name().as_ref().len();
                let mut out = xml.to_string();
                out.insert_str(
                    bom.len() + name_end,
                    &format!(" xmlns:{prefix}=\"{namespace}\""),
                );
                return Ok(out);
            }
            Event::Eof => return Err("XML part has no root element".into()),
            _ => {}
        }
    }
}

/// The first element or attribute prefix in `xml` with no declaration in
/// scope, or None when every name resolves. Attributes are the load-bearing
/// half: `NsReader` resolves only element names unasked.
fn first_unbound_prefix(xml: &str) -> SurgeryResult<Option<String>> {
    let mut reader = NsReader::from_str(xml);
    loop {
        match reader.read_resolved_event()? {
            (_, Event::Eof) => return Ok(None),
            (ResolveResult::Unknown(prefix), _) => {
                return Ok(Some(String::from_utf8_lossy(&prefix).into_owned()));
            }
            (_, Event::Start(start)) | (_, Event::Empty(start)) => {
                for attribute in start.attributes() {
                    let attribute = attribute?;
                    if let (ResolveResult::Unknown(prefix), _) =
                        reader.resolver().resolve_attribute(attribute.key)
                    {
                        return Ok(Some(String::from_utf8_lossy(&prefix).into_owned()));
                    }
                }
            }
            _ => {}
        }
    }
}

// ── Structural coordinate mapping ──────────────────────────────────

/// Indices past any real workbook axis (Excel tops out at 1,048,576 rows);
/// keeps segment arithmetic away from integer bounds.
const AXIS_MAX: i64 = 1 << 40;

/// `current = original + offset` for every original index in
/// `start..=end` (1-based, inclusive, original coordinate space).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AxisSegment {
    start: i64,
    end: i64,
    offset: i64,
}

/// Piecewise-linear mapping from ORIGINAL 1-based indices (rows or columns
/// of the imported package) to CURRENT model indices, built by replaying
/// the ledger's structural operations. Segments are disjoint and ascending
/// in both coordinate spaces; original indices whose band was deleted have
/// no segment and map to `None`.
///
/// It also keeps the replayed steps in order: Excel moves a RANGE one step
/// at a time (an insert strictly inside expands it, a later delete shrinks
/// it), and the composed segments, which only know original indices, cannot
/// reproduce that once a delete takes inserted indices (see `anchors`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct AxisMap {
    segments: Vec<AxisSegment>,
    steps: Vec<AxisStep>,
}

/// One replayed structural edit, in CURRENT coordinates at the time it ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AxisStep {
    Insert { at: i64, count: i64 },
    Delete { at: i64, count: i64 },
}

impl AxisMap {
    fn identity() -> Self {
        Self {
            segments: vec![AxisSegment {
                start: 1,
                end: AXIS_MAX,
                offset: 0,
            }],
            steps: Vec::new(),
        }
    }

    fn is_identity(&self) -> bool {
        self.segments
            == [AxisSegment {
                start: 1,
                end: AXIS_MAX,
                offset: 0,
            }]
    }

    /// Replay an insertion of `count` indices before CURRENT position `at`:
    /// everything at or past `at` shifts up (engine `insert_rows`/`insert_cols`
    /// semantics).
    fn insert(&mut self, at: u32, count: u32) {
        let (at, count) = (i64::from(at), i64::from(count));
        if at < 1 || count < 1 {
            return;
        }
        self.steps.push(AxisStep::Insert { at, count });
        let mut next = Vec::with_capacity(self.segments.len() + 1);
        for segment in &self.segments {
            let current_start = segment.start + segment.offset;
            let current_end = segment.end + segment.offset;
            if current_end < at {
                next.push(*segment);
            } else if current_start >= at {
                next.push(AxisSegment {
                    offset: segment.offset + count,
                    ..*segment
                });
            } else {
                // The insertion lands inside this segment: split it at the
                // first original index that shifts.
                let split = at - segment.offset;
                next.push(AxisSegment {
                    start: segment.start,
                    end: split - 1,
                    offset: segment.offset,
                });
                next.push(AxisSegment {
                    start: split,
                    end: segment.end,
                    offset: segment.offset + count,
                });
            }
        }
        self.segments = next;
        self.coalesce();
    }

    /// Replay a deletion of the CURRENT band `at..at+count`: originals inside
    /// the band map to nothing, everything past it shifts down.
    fn delete(&mut self, at: u32, count: u32) {
        let (at, count) = (i64::from(at), i64::from(count));
        if at < 1 || count < 1 {
            return;
        }
        self.steps.push(AxisStep::Delete { at, count });
        let band_end = at + count - 1;
        let mut next = Vec::with_capacity(self.segments.len() + 1);
        for segment in &self.segments {
            let current_start = segment.start + segment.offset;
            let current_end = segment.end + segment.offset;
            if current_start < at {
                next.push(AxisSegment {
                    start: segment.start,
                    end: segment.end.min(at - 1 - segment.offset),
                    offset: segment.offset,
                });
            }
            if current_end > band_end {
                next.push(AxisSegment {
                    start: segment.start.max(band_end + 1 - segment.offset),
                    end: segment.end,
                    offset: segment.offset - count,
                });
            }
        }
        self.segments = next;
        self.coalesce();
    }

    /// Merge segments left adjacent in both spaces by earlier splits.
    fn coalesce(&mut self) {
        let mut merged: Vec<AxisSegment> = Vec::with_capacity(self.segments.len());
        for segment in &self.segments {
            match merged.last_mut() {
                Some(last) if last.end + 1 == segment.start && last.offset == segment.offset => {
                    last.end = segment.end;
                }
                _ => merged.push(*segment),
            }
        }
        self.segments = merged;
    }

    /// The segments as `[first, last, offset]`, the manifest's form.
    fn segment_record(&self) -> Vec<[i64; 3]> {
        self.segments
            .iter()
            .map(|segment| [segment.start, segment.end, segment.offset])
            .collect()
    }

    /// Current position of an original index; `None` when its band was
    /// deleted.
    fn forward(&self, original: i64) -> Option<i64> {
        self.segments
            .iter()
            .find(|segment| segment.start <= original && original <= segment.end)
            .map(|segment| original + segment.offset)
    }

    /// Original index behind a current position; `None` when the position
    /// was created by an insertion (it has no original counterpart).
    fn inverse(&self, current: i64) -> Option<i64> {
        self.segments
            .iter()
            .find(|segment| {
                segment.start + segment.offset <= current && current <= segment.end + segment.offset
            })
            .map(|segment| current - segment.offset)
    }

    /// Original subranges covered by a current write range. Inserted
    /// positions have no retained source; split instead of invalidating
    /// unrelated source cells when a write crosses an inserted band.
    fn inverse_range(&self, min: i64, max: i64) -> Vec<(i64, i64)> {
        self.segments
            .iter()
            .filter_map(|segment| {
                let low = min.max(segment.start + segment.offset);
                let high = max.min(segment.end + segment.offset);
                (low <= high).then_some((low - segment.offset, high - segment.offset))
            })
            .collect()
    }

    /// Current-space subranges of the original range `min..=max`: splits
    /// where an insertion landed inside it, drops deleted parts. Ascending
    /// in both spaces.
    fn map_range(&self, min: i64, max: i64) -> Vec<(i64, i64)> {
        let mut ranges = Vec::new();
        for segment in &self.segments {
            let low = segment.start.max(min);
            let high = segment.end.min(max);
            if low <= high {
                ranges.push((low + segment.offset, high + segment.offset));
            }
        }
        ranges
    }
}

/// Both axes of one sheet's structural mapping.
#[derive(Debug, Clone)]
struct SheetMaps {
    rows: AxisMap,
    cols: AxisMap,
}

impl SheetMaps {
    fn identity() -> Self {
        Self {
            rows: AxisMap::identity(),
            cols: AxisMap::identity(),
        }
    }
}

/// Opaque data-table formulas have coordinates but no expression the engine
/// can rewrite. Only translate a whole surviving result rectangle; a split
/// or deleted band needs native Excel table semantics we do not implement.
fn remap_data_table_formula(
    formula: &str,
    anchor: &str,
    maps: &SheetMaps,
) -> Result<String, String> {
    fn cell(reference: &str) -> Result<(i64, i64), String> {
        let bytes = reference.as_bytes();
        let mut index = usize::from(bytes.first() == Some(&b'$'));
        let letters = index;
        while bytes.get(index).is_some_and(u8::is_ascii_alphabetic) {
            index += 1;
        }
        if letters == index {
            return Err("a table reference is not a local A1 cell".into());
        }
        if bytes.get(index) == Some(&b'$') {
            index += 1;
        }
        let digits = index;
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
        if digits == index || index != bytes.len() {
            return Err("a table reference is not a local A1 cell".into());
        }
        let (col, row) =
            parse_cell_ref(reference).ok_or("a table reference is not a valid A1 cell")?;
        if col > 16_384 || row > 1_048_576 {
            return Err("a table reference exceeds worksheet bounds".into());
        }
        Ok((col as i64, row as i64))
    }

    fn mapped_cell(reference: &str, maps: &SheetMaps) -> Result<String, String> {
        let (col, row) = cell(reference)?;
        let mapped_col = maps
            .cols
            .forward(col)
            .ok_or("a table cell or input was deleted")?;
        let mapped_row = maps
            .rows
            .forward(row)
            .ok_or("a table cell or input was deleted")?;
        if !(1..=16_384).contains(&mapped_col) || !(1..=1_048_576).contains(&mapped_row) {
            return Err("a mapped table reference exceeds worksheet bounds".into());
        }
        if (col, row) == (mapped_col, mapped_row) {
            return Ok(reference.into());
        }
        let col_absolute = if reference.starts_with('$') { "$" } else { "" };
        let row_absolute = if reference.trim_start_matches('$').contains('$') {
            "$"
        } else {
            ""
        };
        Ok(format!(
            "{col_absolute}{}{row_absolute}{mapped_row}",
            column_label_one_based(mapped_col as usize)
        ))
    }

    let anchor_position = cell(anchor)?;
    mapped_cell(anchor, maps)?;
    let mut reader = Reader::from_str(formula);
    let Event::Empty(element) = reader
        .read_event()
        .map_err(|_| "invalid retained formula XML")?
    else {
        return Err("invalid retained formula XML".into());
    };
    let mut cursor = 1 + element.name().as_ref().len();
    let mut replacements = Vec::new();
    let mut saw_range = false;
    for attribute in element.attributes() {
        let attribute = attribute.map_err(|_| "invalid retained formula attributes")?;
        // Locate this validated attribute's raw value, keeping every other
        // byte (including unknown attributes, spacing and quotes) unchanged.
        let bytes = formula.as_bytes();
        while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
            cursor += 1;
        }
        if !bytes[cursor..].starts_with(attribute.key.as_ref()) {
            return Err("invalid retained formula attribute layout".into());
        }
        cursor += attribute.key.as_ref().len();
        while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
            cursor += 1;
        }
        if bytes.get(cursor) != Some(&b'=') {
            return Err("invalid retained formula attribute layout".into());
        }
        cursor += 1;
        while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
            cursor += 1;
        }
        let quote = *bytes
            .get(cursor)
            .ok_or("invalid retained formula attribute layout")?;
        if quote != b'\'' && quote != b'"' {
            return Err("invalid retained formula attribute layout".into());
        }
        let start = cursor + 1;
        let end = start + attribute.value.len();
        if bytes.get(start..end) != Some(attribute.value.as_ref()) || bytes.get(end) != Some(&quote)
        {
            return Err("invalid retained formula attribute layout".into());
        }
        cursor = end + 1;
        let name = attribute.key.as_ref();
        if !matches!(name, b"ref" | b"r1" | b"r2") {
            continue;
        }
        let reference =
            attribute_value(&attribute).map_err(|_| "invalid retained table reference")?;
        let mapped = if name == b"ref" {
            saw_range = true;
            let (first, last) = reference
                .split_once(':')
                .unwrap_or((&reference, &reference));
            let (c1, r1) = cell(first)?;
            let (c2, r2) = cell(last)?;
            if c1 > c2
                || r1 > r2
                || !(c1..=c2).contains(&anchor_position.0)
                || !(r1..=r2).contains(&anchor_position.1)
            {
                return Err("the table result range is invalid or excludes its anchor".into());
            }
            for (axis, low, high) in [(&maps.cols, c1, c2), (&maps.rows, r1, r2)] {
                if !axis
                    .segments
                    .iter()
                    .any(|segment| segment.start <= low && high <= segment.end)
                {
                    return Err(
                        "a structural edit splits or deletes part of the table result range".into(),
                    );
                }
            }
            let first = mapped_cell(first, maps)?;
            let last = mapped_cell(last, maps)?;
            if reference.contains(':') {
                format!("{first}:{last}")
            } else {
                first
            }
        } else {
            mapped_cell(&reference, maps)?
        };
        if mapped != reference {
            replacements.push((start..end, mapped));
        }
    }
    if !saw_range {
        return Err("the retained table has no result range".into());
    }
    let mut result = formula.to_string();
    for (range, replacement) in replacements.into_iter().rev() {
        result.replace_range(range, &replacement);
    }
    Ok(result)
}

// ── Ledger replay: sheet tracking ──────────────────────────────────

/// One model sheet as the ledger replay sees it: its current name, its
/// DuckDB id once a recorded post state revealed it, which package sheet it
/// came from (`None` = added since import), and its structural mappings.
#[derive(Debug)]
struct TrackedSheet {
    name: String,
    id: Option<String>,
    origin: Option<usize>,
    maps: SheetMaps,
    /// None = preserve the package's existing tab color. Some(None) =
    /// explicitly clear it; Some(Some(_)) = replace it.
    tab_color_override: Option<Option<String>>,
    /// Frozen (rows, columns) set since import, zeros to unfreeze. `None`
    /// keeps what the package has.
    freeze_panes_override: Option<(u32, u32)>,
    /// Active writes follow sheet identity through renames, and canceled
    /// batches never enter this list. Bounds use source coordinates,
    /// splitting ranges around inserted/deleted bands through AxisMap.
    cell_write_ranges: Vec<(usize, usize, usize, usize)>,
    /// The cells a live batch restyled, in source coordinates like the
    /// writes above. A cell in neither list keeps the style the package
    /// gave it.
    restyle_ranges: Vec<(usize, usize, usize, usize)>,
    /// A live batch named this sheet: wrote or styled a cell, sized a row
    /// or column, added a note, a source or a chart.
    touched: bool,
}

impl TrackedSheet {
    /// A package sheet as imported, or (`origin` absent) one added since.
    fn new(name: String, origin: Option<usize>) -> Self {
        Self {
            name,
            id: None,
            origin,
            maps: SheetMaps::identity(),
            tab_color_override: None,
            freeze_panes_override: None,
            cell_write_ranges: Vec::new(),
            restyle_ranges: Vec::new(),
            touched: false,
        }
    }

    fn record_restyle(&mut self, c1: usize, r1: usize, c2: usize, r2: usize) {
        let columns = self.maps.cols.inverse_range(c1 as i64, c2 as i64);
        let rows = self.maps.rows.inverse_range(r1 as i64, r2 as i64);
        for &(source_c1, source_c2) in &columns {
            for &(source_r1, source_r2) in &rows {
                self.restyle_ranges.push((
                    source_c1 as usize,
                    source_r1 as usize,
                    source_c2 as usize,
                    source_r2 as usize,
                ));
            }
        }
    }

    /// Whether a live batch restyled the cell at this original 1-based
    /// position.
    fn restyled_position(&self, col: usize, row: usize) -> bool {
        self.restyle_ranges
            .iter()
            .any(|&(c1, r1, c2, r2)| (c1..=c2).contains(&col) && (r1..=r2).contains(&row))
    }

    fn record_write(&mut self, c1: usize, r1: usize, c2: usize, r2: usize) {
        let columns = self.maps.cols.inverse_range(c1 as i64, c2 as i64);
        let rows = self.maps.rows.inverse_range(r1 as i64, r2 as i64);
        for &(source_c1, source_c2) in &columns {
            for &(source_r1, source_r2) in &rows {
                self.cell_write_ranges.push((
                    source_c1 as usize,
                    source_r1 as usize,
                    source_c2 as usize,
                    source_r2 as usize,
                ));
            }
        }
    }

    /// Whether the ledger wrote the cell at this original 1-based position.
    fn wrote_position(&self, col: usize, row: usize) -> bool {
        self.cell_write_ranges
            .iter()
            .any(|&(c1, r1, c2, r2)| (c1..=c2).contains(&col) && (r1..=r2).contains(&row))
    }

    /// A ledger write to a cell of a retained data table's result range
    /// other than its anchor, named in current coordinates. `None` when the
    /// range is unreadable: the remap below rejects that on its own.
    fn written_table_cell(&self, formula: &str, anchor: &str) -> Option<String> {
        let anchor = parse_cell_ref(anchor)?;
        let range = data_table_result_range(formula)?;
        let ((c1, r1), (c2, r2)) = parse_a1_range(&range.replace('$', ""))?;
        for &(wc1, wr1, wc2, wr2) in &self.cell_write_ranges {
            let (low_col, high_col) = (wc1.max(c1), wc2.min(c2));
            let (low_row, high_row) = (wr1.max(r1), wr2.min(r2));
            // The anchor is at most one cell, so each overlap is visited
            // for at most two cells.
            for row in low_row..=high_row {
                for col in low_col..=high_col {
                    if (col, row) == anchor {
                        continue;
                    }
                    let current_col = self.maps.cols.forward(col as i64).unwrap_or(col as i64);
                    let current_row = self.maps.rows.forward(row as i64).unwrap_or(row as i64);
                    return Some(format!(
                        "{}{current_row}",
                        column_label_one_based(current_col as usize)
                    ));
                }
            }
        }
        None
    }
}

/// The `ref` result range of a retained `<f t="dataTable" …/>` element.
fn data_table_result_range(formula: &str) -> Option<String> {
    let mut reader = Reader::from_str(formula);
    let Ok(Event::Empty(element)) = reader.read_event() else {
        return None;
    };
    element
        .attributes()
        .filter_map(Result::ok)
        .find(|attribute| attribute.key.as_ref() == b"ref")
        .and_then(|attribute| attribute_value(&attribute).ok())
}

/// Replay the ledger's recorded batches over the package's sheet list.
/// Returns the tracked sheets in the model's canonical order. Errors mean
/// the replay cannot vouch for the mapping and the caller must fall back to
/// the rebuilt-workbook writer.
///
/// Undo and redo batches are folded into BATCH CANCELLATION instead of being
/// replayed. Replaying an undo's operations (the recorded inverse) is not
/// information-preserving for `AxisMap`: a DeleteRows erases the band's
/// original->current segments, and the undo replays as a plain InsertRows
/// whose rows have no original counterpart — `forward()`/`inverse()` return
/// `None` for the restored band, so its `s=` style indices, styled-empty
/// placeholders, and row attributes silently drop even though the content is
/// back where it started (and the export still claims to be lossless).
/// Canceling the delete+undo pair is semantically exact: the undo restores
/// the band to its net-correct CURRENT position, which is exactly where the
/// never-deleted map puts it. This holds even with interleaved same-axis
/// structural operations between a batch and its undo, because the
/// projection stores content in current coordinates and the map only
/// carries the net original->current relation.
fn replay_sheet_tracking(
    package_names: &[String],
    batches: &[SpreadsheetLedgerBatch],
) -> SurgeryResult<Vec<TrackedSheet>> {
    let mut tracked: Vec<TrackedSheet> = package_names
        .iter()
        .enumerate()
        .map(|(index, name)| TrackedSheet::new(name.clone(), Some(index)))
        .collect();

    // The batches whose effects are live at export time. An
    // undoOfSequence=S batch disables S and is itself never replayed; a
    // redoOfSequence=S batch re-enables S and is itself never replayed (its
    // operations equal S's, and the app clears the redo stack on any new
    // apply, so only undo/redo batches sit between S's undo and its redo —
    // replaying S at its own position is equivalent).
    let enabled = live_batch_sequences(batches);

    for batch in batches {
        let history_navigation =
            batch.undo_of_sequence.is_some() || batch.redo_of_sequence.is_some();
        if history_navigation || !enabled.contains(&batch.sequence) {
            // Skipped: a canceled batch nets to nothing, and an undo/redo
            // batch's effect is carried by (not) replaying its root. Its
            // recorded post state describes a transient history the
            // cancellation removed, so no strict verification here — but a
            // post state can still reveal a re-minted sheet id (undoing a
            // sheet delete mints a new DuckDB id for the restored sheet),
            // so adopt ids wherever the name already matches a tracked
            // sheet. Sheet names are unique at any instant, so a name match
            // is unambiguous.
            for (id, name) in &batch.post_sheets {
                if let Some(entry) = tracked.iter_mut().find(|entry| entry.name == *name) {
                    entry.id = Some(id.clone());
                }
            }
            continue;
        }
        for operation in &batch.operations {
            apply_tracking_operation(&mut tracked, operation)?;
        }
        // Recorded post states are authoritative: adopt ids (so later ops
        // that reference sheets by id resolve) and verify the replay's
        // names stayed in lockstep. Exact for enabled batches: the ledger's
        // stack discipline means no enabled batch sits inside a canceled
        // pair, so the replayed prefix state equals the historical state at
        // this batch.
        if batch.post_sheets.is_empty() {
            continue;
        }
        if batch.post_sheets.len() != tracked.len() {
            return Err(format!(
                "Ledger replay diverged: replay tracks {} sheet(s), the recorded post state has {}",
                tracked.len(),
                batch.post_sheets.len()
            )
            .into());
        }
        for (entry, (id, name)) in tracked.iter_mut().zip(&batch.post_sheets) {
            if entry.name != *name && entry.id.as_deref() != Some(id.as_str()) {
                return Err(format!(
                    "Ledger replay diverged: replay has sheet '{}' where the recorded post state has '{name}'",
                    entry.name
                )
                .into());
            }
            entry.id = Some(id.clone());
            entry.name = name.clone();
        }
    }
    Ok(tracked)
}

fn tracked_position(tracked: &[TrackedSheet], sheet: &str) -> SurgeryResult<usize> {
    tracked
        .iter()
        .position(|entry| entry.name == sheet || entry.id.as_deref() == Some(sheet))
        .ok_or_else(|| format!("Ledger references unknown sheet '{sheet}'").into())
}

fn apply_tracking_operation(
    tracked: &mut Vec<TrackedSheet>,
    operation: &SpreadsheetModelOperation,
) -> SurgeryResult<()> {
    match operation {
        SpreadsheetModelOperation::SetCell { sheet, cell, .. } => {
            let position = tracked_position(tracked, sheet)?;
            tracked[position].touched = true;
            if let Some((col, row)) = parse_cell_ref(cell) {
                tracked[position].record_write(col, row, col, row);
            }
        }
        SpreadsheetModelOperation::SetCells { sheet_name, cells } => {
            let position = tracked_position(tracked, sheet_name)?;
            tracked[position].touched = true;
            for cell in cells {
                if let Some((col, row)) = parse_cell_ref(&cell.cell_ref) {
                    tracked[position].record_write(col, row, col, row);
                }
            }
        }
        SpreadsheetModelOperation::FillDown {
            sheet_name,
            source_ref,
            target_end_row,
        } => {
            let position = tracked_position(tracked, sheet_name)?;
            tracked[position].touched = true;
            if let Some(((c1, _), (c2, r2))) = parse_a1_range(source_ref) {
                tracked[position].record_write(c1, r2 + 1, c2, *target_end_row as usize);
            }
        }
        SpreadsheetModelOperation::InsertRows {
            sheet_name,
            row,
            count,
        } => {
            let position = tracked_position(tracked, sheet_name)?;
            tracked[position].maps.rows.insert(*row, *count);
        }
        SpreadsheetModelOperation::DeleteRows {
            sheet_name,
            row,
            count,
        } => {
            let position = tracked_position(tracked, sheet_name)?;
            tracked[position].maps.rows.delete(*row, *count);
        }
        SpreadsheetModelOperation::InsertCols {
            sheet_name,
            col,
            count,
        } => {
            let position = tracked_position(tracked, sheet_name)?;
            tracked[position].maps.cols.insert(*col, *count);
        }
        SpreadsheetModelOperation::DeleteCols {
            sheet_name,
            col,
            count,
        } => {
            let position = tracked_position(tracked, sheet_name)?;
            tracked[position].maps.cols.delete(*col, *count);
        }
        SpreadsheetModelOperation::AddSheet { name, index } => {
            // Same placement rule as the apply path.
            let position = index
                .map(|value| (value as usize).min(tracked.len()))
                .unwrap_or(tracked.len());
            tracked.insert(position, TrackedSheet::new(name.trim().to_string(), None));
        }
        SpreadsheetModelOperation::RenameSheet { old, new } => {
            let position = tracked_position(tracked, old)?;
            tracked[position].name = new.trim().to_string();
        }
        SpreadsheetModelOperation::DeleteSheet { name } => {
            let position = tracked_position(tracked, name)?;
            tracked.remove(position);
        }
        SpreadsheetModelOperation::MoveSheet { name, index } => {
            let position = tracked_position(tracked, name)?;
            let target = (*index as usize).min(tracked.len().saturating_sub(1));
            if position != target {
                let sheet = tracked.remove(position);
                tracked.insert(target, sheet);
            }
        }
        SpreadsheetModelOperation::CopySheet {
            source,
            name,
            index,
        } => {
            let source_position = tracked_position(tracked, source)?;
            let tab_color_override = tracked[source_position].tab_color_override.clone();
            let position = (*index as usize).min(tracked.len());
            let mut copy = TrackedSheet::new(name.trim().to_string(), None);
            copy.tab_color_override = tab_color_override;
            tracked.insert(position, copy);
        }
        SpreadsheetModelOperation::SetSheetTabColor { name, color } => {
            let position = tracked_position(tracked, name)?;
            tracked[position].tab_color_override = Some(color.clone());
        }
        SpreadsheetModelOperation::SetFreezePanes {
            sheet_name,
            rows,
            columns,
        } => {
            let position = tracked_position(tracked, sheet_name)?;
            tracked[position].freeze_panes_override = Some((*rows, *columns));
        }
        // Exhaustive on purpose: none of the rest writes a cell value. A new
        // value-writing operation must record its writes above, or export
        // would re-emit a retained data-table formula over the user's value.
        SpreadsheetModelOperation::SetCellStyles { sheet_name, styles } => {
            let Some(entry) = touch_sheet(tracked, sheet_name) else {
                return Ok(());
            };
            for style in styles {
                let range = parse_a1_range(&style.cell)
                    .or_else(|| parse_cell_ref(&style.cell).map(|cell| (cell, cell)));
                if let Some(((c1, r1), (c2, r2))) = range {
                    entry.record_restyle(c1.min(c2), r1.min(r2), c1.max(c2), r1.max(r2));
                }
            }
        }
        SpreadsheetModelOperation::SetColumnWidth { sheet_name, .. }
        | SpreadsheetModelOperation::SetRowHeight { sheet_name, .. }
        | SpreadsheetModelOperation::AddChart { sheet_name, .. } => {
            touch_sheet(tracked, sheet_name);
        }
        SpreadsheetModelOperation::AddComment { sheet, .. }
        | SpreadsheetModelOperation::AttachSource { sheet, .. }
        | SpreadsheetModelOperation::RemoveSource { sheet, .. }
        | SpreadsheetModelOperation::DetachSource { sheet, .. } => {
            touch_sheet(tracked, sheet);
        }
        // Workbook annotations change no worksheet, and a chart batch
        // already has every sheet rebuilt (see `changes_chart`).
        SpreadsheetModelOperation::UpdateChart { .. }
        | SpreadsheetModelOperation::DeleteChart { .. }
        | SpreadsheetModelOperation::AddAssumption { .. }
        | SpreadsheetModelOperation::AddAssertion { .. }
        | SpreadsheetModelOperation::RemoveAssertion { .. } => {}
    }
    Ok(())
}

/// Mark the sheet an operation names as touched and return it. A name the
/// replay cannot place touches every sheet: these operations never failed
/// an export before, and an unplaced one must not leave a sheet looking
/// untouched.
fn touch_sheet<'a>(tracked: &'a mut [TrackedSheet], sheet: &str) -> Option<&'a mut TrackedSheet> {
    let position = tracked
        .iter()
        .position(|entry| entry.name == sheet || entry.id.as_deref() == Some(sheet));
    match position {
        Some(position) => {
            tracked[position].touched = true;
            Some(&mut tracked[position])
        }
        None => {
            for entry in tracked.iter_mut() {
                entry.touched = true;
            }
            None
        }
    }
}

/// Whether an operation moves cells or changes the set of sheets. After
/// one, text retained in every other sheet may name what moved, and sheet
/// ids are no longer the import's.
fn moves_cells_or_sheets(operation: &SpreadsheetModelOperation) -> bool {
    matches!(
        operation,
        SpreadsheetModelOperation::InsertRows { .. }
            | SpreadsheetModelOperation::DeleteRows { .. }
            | SpreadsheetModelOperation::InsertCols { .. }
            | SpreadsheetModelOperation::DeleteCols { .. }
            | SpreadsheetModelOperation::AddSheet { .. }
            | SpreadsheetModelOperation::RenameSheet { .. }
            | SpreadsheetModelOperation::DeleteSheet { .. }
            | SpreadsheetModelOperation::MoveSheet { .. }
            | SpreadsheetModelOperation::CopySheet { .. }
    )
}

fn changes_chart(operation: &SpreadsheetModelOperation) -> bool {
    matches!(
        operation,
        SpreadsheetModelOperation::AddChart { .. }
            | SpreadsheetModelOperation::UpdateChart { .. }
            | SpreadsheetModelOperation::DeleteChart { .. }
    )
}

// ── Model state ────────────────────────────────────────────────────

struct ModelCell {
    row: u32,
    col: u32,
    cell_ref: String,
    display: String,
    value_json: Option<Value>,
    value_type: Option<String>,
    formula: Option<String>,
    number_format: Option<String>,
    /// Model-applied style aspects (cell_styles projection). A styled cell
    /// with no content still appears here (empty display, no value) so its
    /// style exports as a format-only placeholder.
    font_color: Option<String>,
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<bool>,
    fill_color: Option<String>,
    /// Boxed: four edges are most of an unboxed cell record, and a large
    /// sheet holds millions of cells with none.
    borders: Option<Box<SpreadsheetBorders>>,
    align_h: Option<String>,
    align_v: Option<String>,
}

/// A retained Excel table owns its column names. Rewriting a worksheet
/// header alone makes the package disagree with itself and breaks formulas
/// using those names. A write that restored the same text is safe.
fn check_table_header_edits(
    xml: &str,
    entry: &TrackedSheet,
    sheet: &ModelSheet,
) -> SurgeryResult<()> {
    let root = qualified::root(xml, "table")?.ok_or("Expected an Excel table definition")?;
    let attrs = start_tag_attributes(&xml[root.open])?;
    if attribute(&attrs, "headerRowCount")
        .map(str::parse::<u32>)
        .transpose()?
        == Some(0)
    {
        return Ok(());
    }
    let ((first_col, row), (last_col, last_row)) = attribute(&attrs, "ref")
        .and_then(|range| parse_a1_range(&range.replace('$', "")))
        .ok_or("The Excel table has no readable range")?;
    if first_col > last_col
        || row > last_row
        || last_col > crate::spreadsheet::a1::EXCEL_MAX_COLUMN
        || last_row > crate::spreadsheet::a1::EXCEL_MAX_ROW
    {
        return Err("The Excel table range is outside the worksheet or reversed".into());
    }
    if !entry
        .cell_write_ranges
        .iter()
        .any(|&(c1, r1, c2, r2)| r1 <= row && row <= r2 && first_col <= c2 && c1 <= last_col)
    {
        return Ok(());
    }
    let columns = qualified::root_grandchildren(xml, "tableColumn")?;
    if columns.len() != last_col - first_col + 1 {
        return Err("The Excel table range and column count disagree".into());
    }
    for (offset, header) in columns.into_iter().enumerate() {
        let col = first_col + offset;
        if !entry.wrote_position(col, row) {
            continue;
        }
        let attrs = start_tag_attributes(&xml[header.open])?;
        let expected = unescape_xstring(
            attribute(&attrs, "name").ok_or("The Excel table column has no name")?,
        );
        let actual = sheet
            .cells
            .binary_search_by_key(&(row as u32, col as u32), |c| (c.row, c.col))
            .ok()
            .map(|i| &sheet.cells[i])
            .filter(|c| c.formula.is_none() && c.value_type.as_deref() != Some("e"))
            .and_then(|c| c.value_json.as_ref()?.as_str());
        if actual != Some(expected.as_ref()) {
            return Err(TableHeaderEdit {
                sheet: sheet.name.clone(),
                cell: cell_reference(col as u32, row as u32),
            }
            .into());
        }
    }
    Ok(())
}

impl ModelCell {
    /// True when the cell carries model style aspects that need a composed
    /// xf. Boolean `false` values are explicit clearing directives.
    fn has_model_style(&self) -> bool {
        self.bold.is_some()
            || self.italic.is_some()
            || self.underline.is_some()
            || self.font_color.is_some()
            || self.fill_color.is_some()
            || self.borders.is_some()
            || self.align_h.is_some()
            || self.align_v.is_some()
    }

    /// How the export styles this cell, given the cellXf the original
    /// package assigned it and what the import read from that cellXf.
    ///
    /// Import records a styled cell's style in the model, so a model aspect
    /// equal to the imported one is the file's own formatting, not an edit:
    /// only the aspects that differ are composed over the original xf, and a
    /// cell that differs in nothing keeps its original index untouched.
    fn style_choice(&self, original_xf: Option<u32>, imported: &[ImportedCellXf]) -> StyleChoice {
        let known = original_xf.and_then(|index| Some((index, imported.get(index as usize)?)));
        let Some((index, imported)) = known else {
            return self.style_choice_without_baseline(original_xf);
        };
        fn changed<T: Clone + PartialEq>(model: &Option<T>, imported: &Option<T>) -> Option<T> {
            if model == imported {
                None
            } else {
                model.clone()
            }
        }
        let style = &imported.style;
        let key = StyledXfKey {
            original_xf: Some(index),
            // The model's absent number format is General: a cell that lost
            // its imported format says so, one that kept it inherits.
            number_format: (self.number_format != imported.number_format).then(|| {
                self.number_format
                    .clone()
                    .unwrap_or_else(|| "General".into())
            }),
            font_color: changed(&self.font_color, &style.font_color),
            bold: changed(&self.bold, &style.bold),
            italic: changed(&self.italic, &style.italic),
            underline: changed(&self.underline, &style.underline),
            fill_color: changed(&self.fill_color, &style.fill_color),
            borders: changed(&self.borders.as_deref().cloned(), &style.borders),
            align_h: changed(&self.align_h, &style.align_h),
            align_v: changed(&self.align_v, &style.align_v),
        };
        let unchanged = StyledXfKey {
            original_xf: Some(index),
            ..StyledXfKey::default()
        };
        if key == unchanged {
            StyleChoice::Original
        } else {
            StyleChoice::Composed(Box::new(key))
        }
    }

    /// The choice for a cell the original package never styled (or styled
    /// with an index its styles part does not hold): model style aspects
    /// compose one xf carrying the number format too; a number format alone
    /// takes a plain xf.
    fn style_choice_without_baseline(&self, original_xf: Option<u32>) -> StyleChoice {
        // The model's absent number format is General, not permission to
        // resurrect an imported destination format. Compose with the original
        // xf so clearing a format still retains its font, fill and borders.
        if !self.has_model_style() && !(original_xf.is_some() && self.number_format.is_none()) {
            return match &self.number_format {
                Some(code) => StyleChoice::Format(code.clone()),
                None => StyleChoice::Original,
            };
        }
        StyleChoice::Composed(Box::new(StyledXfKey {
            original_xf,
            number_format: Some(
                self.number_format
                    .clone()
                    .unwrap_or_else(|| "General".into()),
            ),
            font_color: self.font_color.clone(),
            bold: self.bold,
            italic: self.italic,
            underline: self.underline,
            fill_color: self.fill_color.clone(),
            borders: self.borders.as_deref().cloned(),
            align_h: self.align_h.clone(),
            align_v: self.align_v.clone(),
        }))
    }
}

/// Which cellXf an exported cell points at.
#[derive(Debug, PartialEq)]
enum StyleChoice {
    /// What the original package gave it (nothing, for a cell it never held).
    Original,
    /// A plain xf applying this number format.
    Format(String),
    /// An xf composed for this key.
    Composed(Box<StyledXfKey>),
}

struct ModelSheet {
    sheet_id: String,
    name: String,
    tab_color: Option<String>,
    /// Frozen (rows, columns); zeros when nothing is frozen.
    freeze_panes: (u32, u32),
    /// Sorted by (row, col).
    cells: Vec<ModelCell>,
    /// Custom column widths (1-based col -> engine pixels), from the
    /// model's column_widths projection.
    widths: BTreeMap<u32, f64>,
    /// Custom row heights (1-based row -> engine pixels), from the model's
    /// row_heights projection.
    heights: BTreeMap<u32, f64>,
    /// The notes GlassWork added (`add_comment`, and `attach_source`
    /// citations), one per cell, in cell order. The import never models a
    /// file's own notes.
    notes: Vec<notes::ModelNote>,
    /// The range each array formula fills, by the formula's cell.
    array_ranges: HashMap<String, String>,
}

/// Load the model's sheets from its committed projection (the same DuckDB
/// state engine sessions hydrate from), in canonical sheet order, without
/// their cells (see `load_model_cells`).
fn load_model_sheets(model_id: &str) -> SurgeryResult<Vec<ModelSheet>> {
    let record = get_model_record(model_id)?;
    let conn = open_duckdb(&record.duckdb_path)?;
    let conn = conn.lock();

    let mut sheets: Vec<ModelSheet> = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT id, name, tab_color, COALESCE(frozen_rows, 0), COALESCE(frozen_columns, 0)
             FROM sheets WHERE model_id = ?1 ORDER BY sheet_index",
        )?;
        let mut rows = stmt.query(duckdb::params![record.model_id.as_str()])?;
        while let Some(row) = rows.next()? {
            sheets.push(ModelSheet {
                sheet_id: row.get(0)?,
                name: row.get(1)?,
                tab_color: row.get(2)?,
                freeze_panes: (
                    row.get::<_, i64>(3)?.max(0) as u32,
                    row.get::<_, i64>(4)?.max(0) as u32,
                ),
                cells: Vec::new(),
                widths: BTreeMap::new(),
                heights: BTreeMap::new(),
                notes: Vec::new(),
                array_ranges: HashMap::new(),
            });
        }
    }
    for ((sheet_id, formula_cell), range) in model_array_ranges(&conn, &record.model_id)? {
        if let Some(sheet) = sheets.iter_mut().find(|sheet| sheet.sheet_id == sheet_id) {
            sheet.array_ranges.insert(formula_cell, range);
        }
    }
    for sheet in sheets.iter_mut() {
        for (col, width) in crate::storage::spreadsheet_model::column_widths_for_sheet(
            &conn,
            &record.model_id,
            &sheet.sheet_id,
        )? {
            if col >= 1 {
                sheet.widths.insert(col as u32, width);
            }
        }
        for (row, height) in crate::storage::spreadsheet_model::row_heights_for_sheet(
            &conn,
            &record.model_id,
            &sheet.sheet_id,
        )? {
            if row >= 1 {
                sheet.heights.insert(row as u32, height);
            }
        }
    }

    {
        let mut stmt = conn.prepare(&format!(
            "SELECT sheet_id, cell_ref, author, body, cites_source FROM ({MODEL_NOTE_ROWS_SQL})
             ORDER BY sheet_id, cell_ref, created_at, ord"
        ))?;
        let mut comments: HashMap<String, Vec<notes::NoteRow>> = HashMap::new();
        let mut rows = stmt.query(duckdb::params![record.model_id.as_str()])?;
        while let Some(row) = rows.next()? {
            comments
                .entry(row.get(0)?)
                .or_default()
                .push(notes::NoteRow {
                    cell: row.get(1)?,
                    author: row.get(2)?,
                    body: row.get(3)?,
                    cites_source: row.get(4)?,
                });
        }
        for sheet in sheets.iter_mut() {
            if let Some(rows) = comments.remove(&sheet.sheet_id) {
                sheet.notes = notes::merge_comments(rows);
            }
        }
    }
    Ok(sheets)
}

/// Load the cells and cell styles of every sheet not `kept_whole` (parallel
/// to `sheets`): a sheet copied from the package needs neither.
fn load_model_cells(
    model_id: &str,
    sheets: &mut [ModelSheet],
    kept_whole: &[bool],
) -> SurgeryResult<()> {
    let record = get_model_record(model_id)?;
    let conn = open_duckdb(&record.duckdb_path)?;
    let conn = conn.lock();
    let kept_ids: HashSet<String> = sheets
        .iter()
        .zip(kept_whole)
        .filter(|(_, kept)| **kept)
        .map(|(sheet, _)| sheet.sheet_id.clone())
        .collect();

    let mut stmt = conn.prepare(
        "SELECT sheet_id, cell_ref, row_index, column_index,
                COALESCE(display_value, ''), value_json, formula, number_format, value_type
         FROM cells WHERE model_id = ?1
         ORDER BY sheet_id, row_index, column_index",
    )?;
    // A package spells formulas its own way, so the cells are loaded
    // already spelled for it.
    let mut spelling =
        ExcelFormulaSpelling::new(sheets.iter().map(|sheet| sheet.name.clone()).collect());
    let mut rows = stmt.query(duckdb::params![record.model_id.as_str()])?;
    while let Some(row) = rows.next()? {
        let sheet_id: String = row.get(0)?;
        let cell_ref: String = row.get(1)?;
        let row_index: i64 = row.get(2)?;
        let column_index: i64 = row.get(3)?;
        let display: String = row.get(4)?;
        let value_json_text: Option<String> = row.get(5)?;
        let formula: Option<String> = row.get(6)?;
        let number_format: Option<String> = row.get(7)?;
        let value_type: Option<String> = row.get(8)?;
        if kept_ids.contains(&sheet_id) {
            continue;
        }
        let Some(sheet) = sheets.iter_mut().find(|sheet| sheet.sheet_id == sheet_id) else {
            continue;
        };
        let formula = formula
            .filter(|formula| !formula.trim().is_empty())
            .map(|formula| {
                let file = spelling.file_formula(
                    &sheet.name,
                    row_index.max(1) as i32,
                    column_index.max(1) as i32,
                    &formula,
                );
                if file.needs_array_evaluation {
                    sheet
                        .array_ranges
                        .entry(cell_ref.clone())
                        .or_insert_with(|| cell_ref.clone());
                }
                format!("={}", file.text)
            });
        sheet.cells.push(ModelCell {
            row: row_index.max(1) as u32,
            col: column_index.max(1) as u32,
            cell_ref,
            display,
            value_json: value_json_text
                .as_deref()
                .map(serde_json::from_str::<Value>)
                .transpose()?,
            value_type,
            formula,
            number_format: number_format.filter(|format| !format.trim().is_empty()),
            font_color: None,
            bold: None,
            italic: None,
            underline: None,
            fill_color: None,
            borders: None,
            align_h: None,
            align_v: None,
        });
    }

    // Overlay the model's per-cell styles. A styled cell the projection
    // does not hold (style on an EMPTY cell) becomes a content-less
    // ModelCell so its style exports as a format-only placeholder.
    for sheet in sheets.iter_mut() {
        if kept_ids.contains(&sheet.sheet_id) {
            continue;
        }
        let index: HashMap<String, usize> = sheet
            .cells
            .iter()
            .enumerate()
            .map(|(position, cell)| (cell.cell_ref.clone(), position))
            .collect();
        for (cell_ref, style) in crate::storage::spreadsheet_model::cell_styles_for_sheet(
            &conn,
            &record.model_id,
            &sheet.sheet_id,
        )? {
            match index.get(&cell_ref) {
                Some(&position) => {
                    let cell = &mut sheet.cells[position];
                    cell.font_color = style.font_color;
                    cell.bold = style.bold;
                    cell.italic = style.italic;
                    cell.underline = style.underline;
                    cell.fill_color = style.fill_color;
                    cell.borders = style.borders.map(Box::new);
                    cell.align_h = style.align_h;
                    cell.align_v = style.align_v;
                }
                None => {
                    let Some((col, row)) = parse_cell_ref(&cell_ref) else {
                        continue;
                    };
                    sheet.cells.push(ModelCell {
                        row: row as u32,
                        col: col as u32,
                        cell_ref,
                        display: String::new(),
                        value_json: None,
                        value_type: None,
                        formula: None,
                        number_format: None,
                        font_color: style.font_color,
                        bold: style.bold,
                        italic: style.italic,
                        underline: style.underline,
                        fill_color: style.fill_color,
                        borders: style.borders.map(Box::new),
                        align_h: style.align_h,
                        align_v: style.align_v,
                    });
                }
            }
        }
        sheet.cells.sort_by_key(|cell| (cell.row, cell.col));
    }

    Ok(())
}

// ── Package reading and writing ────────────────────────────────────

struct PackagePart {
    name: String,
    is_dir: bool,
    /// Its unpacked size.
    size: u64,
    content: PartContent,
}

/// Where a part's bytes are. A workbook's worksheets unpack to several
/// times the package's size, and an export needs each of them only while
/// it rebuilds that sheet, so a large part stays in the package until
/// something asks for it.
enum PartContent {
    Held(Vec<u8>),
    /// Unpacked from the source package, where it is entry `index`, on
    /// each read.
    InPackage {
        package: std::rc::Rc<Path>,
        index: usize,
    },
}

/// The unpacked size from which a part is left in the package.
const PART_LEFT_IN_PACKAGE_BYTES: usize = 1 << 20;

impl PackagePart {
    #[cfg(test)]
    fn held(name: &str, xml: &str) -> Self {
        Self {
            name: name.to_string(),
            is_dir: false,
            size: xml.len() as u64,
            content: PartContent::Held(xml.as_bytes().to_vec()),
        }
    }

    fn bytes(&self) -> SurgeryResult<Cow<'_, [u8]>> {
        match &self.content {
            PartContent::Held(bytes) => Ok(Cow::Borrowed(bytes)),
            PartContent::InPackage { package, index } => {
                let mut archive = zip::ZipArchive::new(std::fs::File::open(package)?)?;
                let mut bytes = Vec::new();
                archive.by_index(*index)?.read_to_end(&mut bytes)?;
                Ok(Cow::Owned(bytes))
            }
        }
    }

    fn text(&self) -> SurgeryResult<String> {
        Ok(String::from_utf8(self.bytes()?.into_owned())?)
    }
}

/// The package's parts in order, with the names of the parts that held a
/// character XML forbids (see `escape_forbidden_characters`). Such a part
/// is held healed whatever its size: the package's copy is the unhealed
/// one.
fn read_package(path: &Path) -> SurgeryResult<(Vec<PackagePart>, Vec<String>)> {
    let package: std::rc::Rc<Path> = path.into();
    let mut archive = zip::ZipArchive::new(std::fs::File::open(path)?)?;
    let mut parts = Vec::with_capacity(archive.len());
    let mut escaped = Vec::new();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        let name = entry.name()?.into_owned();
        let is_dir = entry.is_dir();
        let mut bytes = Vec::new();
        if !is_dir {
            entry.read_to_end(&mut bytes)?;
        }
        let healed = escape_forbidden_characters(&name, &mut bytes);
        if healed {
            escaped.push(name.clone());
        }
        let size = bytes.len() as u64;
        let content = if bytes.len() >= PART_LEFT_IN_PACKAGE_BYTES && !healed {
            PartContent::InPackage {
                package: package.clone(),
                index,
            }
        } else {
            PartContent::Held(bytes)
        };
        parts.push(PackagePart {
            name,
            is_dir,
            size,
            content,
        });
    }
    Ok((parts, escaped))
}

/// Write the surgery output: original parts in original order, minus
/// `removals`, with `replacements` swapped in (replacements without an
/// original part — added sheets — are appended). Atomic: a sibling temp file
/// is renamed over `output`, so a failure never leaves a truncated package.
fn write_package(
    output: &Path,
    parts: &[PackagePart],
    mut replacements: BTreeMap<String, Vec<u8>>,
    removals: &[String],
) -> SurgeryResult<()> {
    if let Some(parent) = output.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temp_path = output.with_extension(format!(
        "{}.surgery.tmp",
        output
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("zip")
    ));
    let file = std::fs::File::create(&temp_path)?;
    let mut writer = zip::ZipWriter::new(file);
    // zip 9 stamps the host OS as the "made by" system; keep one value so an
    // export does not differ by platform.
    let options = zip::write::SimpleFileOptions::default().system(zip::System::Unix);
    for part in parts {
        if removals.iter().any(|removal| removal == &part.name) {
            continue;
        }
        if part.is_dir {
            writer.add_directory(part.name.clone(), options)?;
            continue;
        }
        writer.start_file(part.name.clone(), options)?;
        match replacements.remove(&part.name) {
            Some(bytes) => writer.write_all(&bytes)?,
            None => writer.write_all(&part.bytes()?)?,
        }
    }
    for (name, bytes) in replacements {
        writer.start_file(name, options)?;
        writer.write_all(&bytes)?;
    }
    writer.finish()?;
    crate::utils::commit_sibling_temp_file(&temp_path, output)?;
    Ok(())
}

// ── Chart injection ────────────────────────────────────────────────

const CHART_CONTENT_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.drawingml.chart+xml";
const DRAWING_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.drawing+xml";
const DRAWING_RELATIONSHIP_TYPE: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/drawing";
const CHART_RELATIONSHIP_TYPE: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/chart";

/// Charts of one model sheet, in stable projection order. `sheet_index`
/// indexes `model_sheets`/`sheet_part_names`.
struct SheetCharts {
    sheet_index: usize,
    charts: Vec<crate::storage::spreadsheet_model::SpreadsheetChartRow>,
}

/// Where the retained charts the chart path handles are placed: each
/// imported chart whose model row is live (an edit that reaches it rewrites
/// it) or was deleted (its placement is removed). The model decides: with no
/// such row nothing is chart-owned and nothing is parsed, and the origins
/// come from the import record. Only a model created without that record
/// (an older or compatibility import) falls back to the importer's
/// enumeration of the package, as the chart path itself does. Any other
/// chart is the anchor checks' to name.
fn chart_path_origins(
    model_id: &str,
    source_package: &Path,
    batches: &[SpreadsheetLedgerBatch],
) -> SurgeryResult<Vec<SpreadsheetImportedChartOrigin>> {
    let live: HashSet<String> = {
        let record = get_model_record(model_id)?;
        let conn = open_duckdb(&record.duckdb_path)?;
        let conn = conn.lock();
        crate::storage::spreadsheet_model::charts_for_model(&conn, &record.model_id)?
            .into_iter()
            .map(|chart| chart.state.id)
            .filter(|id| is_imported_chart_id(model_id, id))
            .collect()
    };
    let deleted: HashSet<&str> = batches
        .iter()
        .flat_map(|batch| &batch.operations)
        .filter_map(|operation| match operation {
            SpreadsheetModelOperation::DeleteChart { chart_id }
                if is_imported_chart_id(model_id, chart_id) =>
            {
                Some(chart_id.as_str())
            }
            _ => None,
        })
        .collect();
    if live.is_empty() && deleted.is_empty() {
        return Ok(Vec::new());
    }
    let handled = |id: &str| live.contains(id) || deleted.contains(id);
    let recorded: Vec<Option<SpreadsheetImportedChartOrigin>> = model_imported_charts(model_id)?
        .into_iter()
        .map(|chart| chart.origin)
        .collect();
    // An import may also have recorded a chart without its origin (older
    // events did): the chart path re-derives every origin from the package,
    // so do the same for a handled chart the record cannot place.
    let unplaced = recorded.is_empty()
        || recorded.iter().enumerate().any(|(index, origin)| {
            origin.is_none() && handled(&imported_chart_id(model_id, index))
        });
    let origins = if unplaced {
        let derived = super::xlsx_import::read_xlsx_workbook_features(source_package)?
            .charts
            .into_iter()
            .map(|chart| chart.origin);
        fill_chart_origins(recorded, derived)
    } else {
        recorded
    };
    Ok(handled_chart_origins(model_id, origins, handled))
}

/// Recorded origins, each missing one taken from the package's own
/// enumeration at the same position (ids are positional over it). With no
/// record at all the enumeration is the whole answer.
fn fill_chart_origins(
    recorded: Vec<Option<SpreadsheetImportedChartOrigin>>,
    derived: impl IntoIterator<Item = Option<SpreadsheetImportedChartOrigin>>,
) -> Vec<Option<SpreadsheetImportedChartOrigin>> {
    let derived: Vec<_> = derived.into_iter().collect();
    if recorded.is_empty() {
        return derived;
    }
    recorded
        .into_iter()
        .enumerate()
        .map(|(index, origin)| origin.or_else(|| derived.get(index).cloned().flatten()))
        .collect()
}

/// The chart parts the drawings of `sheet_parts` hold. A deleted sheet's
/// part leaves the package while its drawing and charts may stay as
/// unreferenced parts; they plot nothing the user can see go stale.
fn chart_parts_of_sheets(
    parts: &[PackagePart],
    sheet_parts: &[&str],
) -> SurgeryResult<HashSet<String>> {
    let mut charts = HashSet::new();
    for sheet_part in sheet_parts {
        for (_, kind, drawing) in sheet_relationships(parts, sheet_part)? {
            if !kind.ends_with("/drawing") {
                continue;
            }
            for (_, kind, chart) in sheet_relationships(parts, &drawing)? {
                if kind.ends_with("/chart") {
                    charts.insert(chart);
                }
            }
        }
    }
    Ok(charts)
}

/// The parts only `removed_sheets` reach through relationships: what a
/// deleted sheet leaves behind with nothing in the workbook showing it.
fn orphaned_parts(
    parts: &[PackagePart],
    removed_sheets: &[&str],
) -> SurgeryResult<HashSet<String>> {
    if removed_sheets.is_empty() {
        return Ok(HashSet::new());
    }
    let reachable = |roots: &[&str], skip: &[&str]| -> SurgeryResult<HashSet<String>> {
        let mut seen: HashSet<String> = HashSet::new();
        let mut pending: Vec<String> = roots.iter().map(|root| root.to_string()).collect();
        while let Some(part) = pending.pop() {
            if skip.contains(&part.as_str()) || !seen.insert(part.clone()) {
                continue;
            }
            for (_, _, target) in sheet_relationships(parts, &part)? {
                pending.push(target);
            }
        }
        Ok(seen)
    };
    let kept = reachable(&["xl/workbook.xml"], removed_sheets)?;
    Ok(reachable(removed_sheets, &[])?
        .into_iter()
        .filter(|part| !kept.contains(part))
        .collect())
}

/// The origins (in the importer's order, so position gives the imported
/// chart id) of the charts `handled` accepts by id.
fn handled_chart_origins(
    model_id: &str,
    recorded: impl IntoIterator<Item = Option<SpreadsheetImportedChartOrigin>>,
    handled: impl Fn(&str) -> bool,
) -> Vec<SpreadsheetImportedChartOrigin> {
    recorded
        .into_iter()
        .enumerate()
        .filter(|(index, _)| handled(&imported_chart_id(model_id, *index)))
        .filter_map(|(_, origin)| origin)
        .collect()
}

/// What the chart path did to imported charts beyond moving references.
#[derive(Debug, Default)]
struct ChartPathOutcome {
    /// Imported chart parts redrawn from the model, losing their styling.
    redrawn: Vec<String>,
    /// Series formulas a spliced chart kept as written (its spec does not
    /// model them), by chart part, for the anchor checks to name.
    kept_formulas: Vec<(String, String)>,
    /// Charts the donor could not render, which the export names.
    unwritten: Vec<super::xlsx_chart::UnwrittenChart>,
}

/// Render changed/new charts in a donor workbook. An imported chart whose
/// references are all its edit changed (a range that moved with its
/// cells, a renamed sheet) keeps its part, with the new references spliced
/// in; any other imported plot change replaces its part with the donor's
/// rendering, which the export names. Placement changes replace only the
/// anchor. New charts receive fresh package wiring and append anchors to
/// any existing drawing. The cache pass below handles numeric data edits separately.
// Carry the already-read ledger with the package snapshot rather than read a
// second, potentially newer history while composing this export.
#[allow(clippy::too_many_arguments)]
fn inject_charts(
    model_id: &str,
    source_package: &Path,
    batches: &[SpreadsheetLedgerBatch],
    model_sheets: &[ModelSheet],
    sheet_part_names: &[String],
    parts: &[PackagePart],
    renames: &renames::SheetRenames,
    replacements: &mut BTreeMap<String, Vec<u8>>,
    content_types_xml: &mut String,
) -> SurgeryResult<ChartPathOutcome> {
    let mut outcome = ChartPathOutcome::default();
    let charts = {
        let record = get_model_record(model_id)?;
        let conn = crate::storage::spreadsheet_model::open_duckdb(&record.duckdb_path)?;
        let conn = conn.lock();
        crate::storage::spreadsheet_model::charts_for_model(&conn, &record.model_id)?
    };
    let active_ids: HashSet<_> = charts.iter().map(|chart| chart.state.id.as_str()).collect();
    // Absence alone is not deletion: older imports may never have modeled a
    // retained chart. Require an explicit delete plus the current projection;
    // an undone delete has a live row again, including after cold replay.
    let deleted_ids = batches
        .iter()
        .flat_map(|batch| &batch.operations)
        .filter_map(|operation| match operation {
            SpreadsheetModelOperation::DeleteChart { chart_id }
                if is_imported_chart_id(model_id, chart_id)
                    && !active_ids.contains(chart_id.as_str()) =>
            {
                Some(chart_id.as_str())
            }
            _ => None,
        })
        .collect::<BTreeSet<_>>();
    let charts = charts
        .into_iter()
        // Imported charts are already present in the retained package.
        // Grafting an unchanged projection duplicates the original chart
        // on every edited export, even for an unrelated cell/sheet edit.
        .filter(|chart| {
            !(is_imported_chart_id(model_id, &chart.state.id)
                && chart.state.created_at == chart.state.updated_at)
        })
        .collect::<Vec<_>>();
    if charts.is_empty() && deleted_ids.is_empty() {
        return Ok(outcome);
    }
    // The retained package owns identity; never trust caller-supplied origin
    // paths. The same mapping handles replacement and explicit deletion.
    // Ids are positional over the reader's enumeration, so each re-derived
    // origin must equal the one recorded at import (older imports recorded
    // none): a reader that learned a chart kind or reordered its anchor
    // walk would otherwise aim an edit at the neighbouring placement.
    let recorded = model_imported_charts(model_id)?;
    let mut imported_charts = HashMap::new();
    let mut mismatched = HashSet::new();
    let derived = super::xlsx_import::read_xlsx_workbook_features(source_package)?.charts;
    for (index, chart) in derived.into_iter().enumerate() {
        let id = imported_chart_id(model_id, index);
        let recorded_origin = recorded.get(index).and_then(|chart| chart.origin.as_ref());
        if recorded_origin.is_some_and(|origin| chart.origin.as_ref() != Some(origin)) {
            mismatched.insert(id.clone());
        }
        imported_charts.insert(id, chart);
    }
    let verified = |id: &str| -> SurgeryResult<()> {
        if mismatched.contains(id) {
            return Err(format!(
                "Imported chart {id} no longer matches its recorded origin in the retained \
                 package; refusing to patch a placement by position"
            )
            .into());
        }
        Ok(())
    };
    for id in deleted_ids {
        verified(id)?;
        let origin = imported_charts
            .get(id)
            .and_then(|chart| chart.origin.as_ref())
            .ok_or("Deleted imported chart could not be matched to its retained origin")?;
        let mut drawing = current_package_text(&origin.drawing_part, parts, replacements)?;
        let span = drawing_chart_anchor_span(&drawing, &origin.relationship_id)?;
        drawing.replace_range(span, "");
        replacements.insert(origin.drawing_part.clone(), drawing.into_bytes());
        // Keep unused chart parts/relationships so unrelated opaque package
        // features stay untouched. Only the visible placement is removed.
    }
    if charts.is_empty() {
        return Ok(outcome);
    }
    // Native sparklines live in worksheet x14 extension XML, not DrawingML.
    // This surgery module intentionally owns only drawing grafts, so take
    // the explicit rebuild path rather than silently dropping a cell chart.
    if charts.iter().any(|chart| {
        chart.state.spec.placement == Some(crate::spreadsheet::ops::SpreadsheetChartPlacement::Cell)
    }) {
        return Err("Cell sparklines require the native rebuilt-workbook export path.".into());
    }

    // Skip any chart the donor cannot render, and name it (as the rebuilt
    // writer does): an unmappable spec, a bad anchor, an unknown sheet id,
    // or a range naming a sheet the donor will not hold (one deleted since
    // the chart was added). Pre-append validation rejects new ones, but a
    // bad LEGACY row must not error here — that would force every future
    // export onto the lossy rebuild. An imported chart skipped here keeps
    // its retained part, so only its edit goes unwritten.
    let sheet_names: Vec<String> = model_sheets
        .iter()
        .map(|sheet| sheet.name.clone())
        .collect();
    let mut mappable = Vec::with_capacity(charts.len());
    for chart in charts {
        let verdict = super::xlsx_chart::validate_spec_sheets(&chart.state.spec, &sheet_names)
            .and_then(|()| {
                super::xlsx_chart::xlsx_chart_from_spec(
                    &chart.state.spec,
                    chart.state.width_px,
                    chart.state.height_px,
                )
                .map(|_| ())
            })
            .and_then(|()| {
                parse_cell_ref(&chart.state.anchor_cell)
                    .map(|_| ())
                    .ok_or_else(|| format!("bad anchor {}", chart.state.anchor_cell))
            });
        if let Err(error) = verdict {
            tracing::warn!(
                "Skipping chart {} in surgery export of {model_id}: {error}",
                chart.state.id
            );
            outcome
                .unwritten
                .push(unwritten_chart(model_id, &chart, error));
            continue;
        }
        mappable.push(chart);
    }
    if mappable.is_empty() {
        return Ok(outcome);
    }

    // Group by model sheet, model order.
    let mut charts_by_sheet: Vec<SheetCharts> = Vec::new();
    for chart in mappable {
        let Some(sheet_index) = model_sheets
            .iter()
            .position(|sheet| sheet.sheet_id == chart.sheet_id)
        else {
            tracing::warn!(
                "Skipping chart {} in surgery export of {model_id}: \
                 unknown sheet id {}",
                chart.state.id,
                chart.sheet_id
            );
            let reason = format!("its sheet {} is not in the model", chart.sheet_id);
            outcome
                .unwritten
                .push(unwritten_chart(model_id, &chart, reason));
            continue;
        };
        match charts_by_sheet
            .iter_mut()
            .find(|entry| entry.sheet_index == sheet_index)
        {
            Some(entry) => entry.charts.push(chart),
            None => charts_by_sheet.push(SheetCharts {
                sheet_index,
                charts: vec![chart],
            }),
        }
    }
    if charts_by_sheet.is_empty() {
        return Ok(outcome);
    }
    charts_by_sheet.sort_by_key(|entry| entry.sheet_index);

    // The retained source is authoritative for imported chart identity,
    // including models imported before origin metadata was recorded. Import
    // order is the same order `imported_chart_id` numbers.
    let donor = render_donor_workbook(model_sheets, &charts_by_sheet)?;
    let mut donor_archive = zip::ZipArchive::new(std::io::Cursor::new(donor))?;
    let mut donor_text = |name: &str| -> SurgeryResult<String> {
        let mut entry = donor_archive.by_name(name).map_err(|error| {
            format!(
                "Donor workbook is missing part {name} ({error}); \
                 rust_xlsxwriter part naming may have changed"
            )
        })?;
        let mut text = String::new();
        entry.read_to_string(&mut text)?;
        Ok(text)
    };

    let mut next_chart_number = next_numbered_part(parts, "xl/charts/chart", ".xml");
    let mut next_drawing_number = next_numbered_part(parts, "xl/drawings/drawing", ".xml");

    for (position, entry) in charts_by_sheet.iter().enumerate() {
        // rust_xlsxwriter numbers drawings sequentially over chart-bearing
        // sheets in worksheet order — which is exactly the order of
        // `charts_by_sheet` (validated by the donor-harvest unit test).
        let donor_drawing_index = position + 1;
        let mut donor_drawing_xml =
            donor_text(&format!("xl/drawings/drawing{donor_drawing_index}.xml"))?;
        let mut drawing_rels_xml = donor_text(&format!(
            "xl/drawings/_rels/drawing{donor_drawing_index}.xml.rels"
        ))?;
        let donor_targets = parse_relationship_targets(&drawing_rels_xml)?;
        if donor_targets.len() != entry.charts.len() {
            return Err(format!(
                "Donor drawing {donor_drawing_index} wires {} chart(s), expected {}",
                donor_targets.len(),
                entry.charts.len()
            )
            .into());
        }

        // Re-home each donor chart part under a free target part number
        // and point the (donor) drawing rels at the new names.
        let mut donor_rel_ids: Vec<&String> = donor_targets.keys().collect();
        donor_rel_ids.sort_by_key(|id| {
            id.strip_prefix("rId")
                .and_then(|number| number.parse::<usize>().ok())
                .unwrap_or(usize::MAX)
        });
        let mut renumbered_targets: Vec<(String, String)> = Vec::new(); // (donor rId, target)
        for (chart_index, donor_rel_id) in donor_rel_ids.into_iter().enumerate() {
            let donor_target = &donor_targets[donor_rel_id];
            let donor_part = resolve_part_relative_target("xl/drawings/drawing.xml", donor_target);
            let chart_xml =
                super::xlsx_chart::explicit_value_only_data_label_flags(&donor_text(&donor_part)?);
            let chart = &entry.charts[chart_index];
            if let Some(imported) = imported_charts.get(&chart.state.id) {
                verified(&chart.state.id)?;
                let origin = imported
                    .origin
                    .as_ref()
                    .ok_or("Imported chart has no retained package origin")?;
                let source_chart = parts
                    .iter()
                    .find(|part| part.name == origin.chart_part)
                    .ok_or("Imported chart part is missing from the retained package")?;
                let existing_drawing =
                    current_package_text(&origin.drawing_part, parts, replacements)?;
                // Moving a chart to a different worksheet needs explicit
                // drawing-relationship surgery. Do not leave it on the old
                // sheet or silently graft a second visible chart.
                let sheet_part = &sheet_part_names[entry.sheet_index];
                let sheet_xml = current_package_text(sheet_part, parts, replacements)?;
                let sheet_rels = current_package_text(
                    &part_rels_name(sheet_part).ok_or("Sheet has no relationships part")?,
                    parts,
                    replacements,
                )?;
                let drawing_rel_id = existing_drawing_rel_id(&sheet_xml)
                    .ok_or("Imported chart worksheet has no drawing")?;
                let targets = parse_relationship_targets(&sheet_rels)?;
                let drawing_target = targets
                    .get(&drawing_rel_id)
                    .ok_or("Imported chart drawing relationship is missing")?;
                if resolve_part_relative_target(sheet_part, drawing_target) != origin.drawing_part {
                    return Err("Moving an imported chart to a different worksheet requires rebuilt-workbook export.".into());
                }
                if chart.state.anchor_cell != imported.anchor_cell
                    || chart.state.width_px != imported.width_px
                    || chart.state.height_px != imported.height_px
                {
                    let replacement = replace_imported_chart_anchor(
                        &existing_drawing,
                        &origin.relationship_id,
                        &donor_drawing_xml,
                        donor_rel_id,
                    )?;
                    replacements.insert(origin.drawing_part.clone(), replacement.into_bytes());
                }
                // The model's chart projection does not represent every
                // imported plot feature (for example, secondary axes). A
                // placement-only edit must not rebuild that richer plot from
                // the donor merely because its drawing anchor changed, and a
                // range that moved with its cells, or a renamed sheet (the
                // rename pass already renamed the part), keeps the part too.
                let mut renamed_import = imported.spec.clone();
                renames.chart_spec(&mut renamed_import);
                if chart.state.spec != renamed_import {
                    let retained = current_package_text(&source_chart.name, parts, replacements)?;
                    match splice_chart_references(&retained, &renamed_import, &chart.state.spec)? {
                        Some(spliced) => {
                            outcome.kept_formulas.extend(
                                spliced
                                    .kept
                                    .into_iter()
                                    .map(|formula| (source_chart.name.clone(), formula)),
                            );
                            replacements
                                .insert(source_chart.name.clone(), spliced.xml.into_bytes());
                        }
                        None => {
                            outcome.redrawn.push(source_chart.name.clone());
                            replacements.insert(source_chart.name.clone(), chart_xml.into_bytes());
                        }
                    }
                }
                let span = drawing_chart_anchor_span(&donor_drawing_xml, donor_rel_id)?;
                donor_drawing_xml.replace_range(span, "");
                continue;
            }
            if is_imported_chart_id(model_id, &chart.state.id) {
                return Err(format!("Imported chart {} could not be matched to its retained original; refusing to duplicate it", chart.state.id).into());
            }
            let target_part = format!("xl/charts/chart{next_chart_number}.xml");
            let target_rel = format!("../charts/chart{next_chart_number}.xml");
            next_chart_number += 1;
            drawing_rels_xml = drawing_rels_xml.replacen(
                &format!("Target=\"{donor_target}\""),
                &format!("Target=\"{target_rel}\""),
                1,
            );
            *content_types_xml = package_wiring::append(
                content_types_xml,
                Wiring::ContentTypes,
                &format!(
                    "<Override PartName=\"/{target_part}\" ContentType=\"{CHART_CONTENT_TYPE}\"/>"
                ),
            )?;
            replacements.insert(target_part, chart_xml.into_bytes());
            renumbered_targets.push((donor_rel_id.clone(), target_rel));
        }

        if renumbered_targets.is_empty() {
            continue;
        }
        let sheet_part = &sheet_part_names[entry.sheet_index];
        let sheet_xml = String::from_utf8(
            replacements
                .get(sheet_part)
                .ok_or_else(|| format!("Rebuilt sheet part {sheet_part} is missing"))?
                .clone(),
        )?;
        let part_text_current = |name: &str| -> SurgeryResult<Option<String>> {
            if let Some(bytes) = replacements.get(name) {
                return Ok(Some(String::from_utf8(bytes.clone())?));
            }
            match parts.iter().find(|part| part.name == name) {
                Some(part) => Ok(Some(part.text()?)),
                None => Ok(None),
            }
        };

        if let Some(existing_rel_id) = existing_drawing_rel_id(&sheet_xml) {
            // The sheet already has a drawing: append the donor anchors to
            // it, with fresh relationship ids in ITS rels part.
            let sheet_rels_part = part_rels_name(sheet_part)
                .ok_or_else(|| format!("No rels name for {sheet_part}"))?;
            let sheet_rels_xml = part_text_current(&sheet_rels_part)?
                .ok_or_else(|| format!("Sheet {sheet_part} has a drawing but no rels part"))?;
            let sheet_targets = parse_relationship_targets(&sheet_rels_xml)?;
            let drawing_target = sheet_targets.get(&existing_rel_id).ok_or_else(|| {
                format!("Sheet drawing relationship {existing_rel_id} has no target")
            })?;
            let drawing_part = resolve_part_relative_target(sheet_part, drawing_target);
            let existing_drawing_xml = part_text_current(&drawing_part)?
                .ok_or_else(|| format!("Drawing part {drawing_part} is missing"))?;
            let existing_rels_part = part_rels_name(&drawing_part)
                .ok_or_else(|| format!("No rels name for {drawing_part}"))?;
            let mut existing_rels_xml =
                part_text_current(&existing_rels_part)?.unwrap_or_else(empty_relationships_xml);
            let next_rel = next_relationship_id_number(&existing_rels_xml)?;

            let mut rel_id_map: HashMap<String, String> = HashMap::new();
            for (fresh_rel_number, (donor_rel_id, target_rel)) in
                (next_rel..).zip(renumbered_targets.iter())
            {
                let fresh = format!("rId{fresh_rel_number}");
                existing_rels_xml = package_wiring::append(
                    &existing_rels_xml,
                    Wiring::Relationships,
                    &format!(
                        "<Relationship Id=\"{fresh}\" Type=\"{CHART_RELATIONSHIP_TYPE}\" \
                         Target=\"{target_rel}\"/>"
                    ),
                )?;
                rel_id_map.insert(donor_rel_id.clone(), fresh);
            }
            let fragment = drawing_anchors_fragment(&donor_drawing_xml)?;
            let fragment =
                declare_anchor_prefixes(&remap_relationship_ids(&fragment, &rel_id_map))?;
            let merged = insert_before(&existing_drawing_xml, "</xdr:wsDr>", &fragment)?;
            replacements.insert(drawing_part, merged.into_bytes());
            replacements.insert(existing_rels_part, existing_rels_xml.into_bytes());
        } else {
            // No drawing yet: add the donor drawing part (renumbered) and
            // wire it into the sheet. All reads through `part_text_current`
            // happen before the inserts (it borrows `replacements`).
            let drawing_number = next_drawing_number;
            next_drawing_number += 1;
            let drawing_part = format!("xl/drawings/drawing{drawing_number}.xml");
            let drawing_rels_part = part_rels_name(&drawing_part)
                .ok_or_else(|| format!("No rels name for {drawing_part}"))?;
            let sheet_rels_part = part_rels_name(sheet_part)
                .ok_or_else(|| format!("No rels name for {sheet_part}"))?;
            let mut sheet_rels_xml =
                part_text_current(&sheet_rels_part)?.unwrap_or_else(empty_relationships_xml);
            let rel_id = format!("rId{}", next_relationship_id_number(&sheet_rels_xml)?);
            sheet_rels_xml = package_wiring::append(
                &sheet_rels_xml,
                Wiring::Relationships,
                &format!(
                    "<Relationship Id=\"{rel_id}\" Type=\"{DRAWING_RELATIONSHIP_TYPE}\" \
                     Target=\"../drawings/drawing{drawing_number}.xml\"/>"
                ),
            )?;
            // Declared locally: an imported worksheet root may not bind `r`.
            let updated_sheet = insert_worksheet_drawing_element(
                &sheet_xml,
                &format!("<drawing r:id=\"{rel_id}\" xmlns:r=\"{RELATIONSHIPS_XMLNS}\"/>"),
            )?;
            *content_types_xml = package_wiring::append(content_types_xml, Wiring::ContentTypes,
                &format!(
                    "<Override PartName=\"/{drawing_part}\" ContentType=\"{DRAWING_CONTENT_TYPE}\"/>"
                ),
            )?;
            replacements.insert(drawing_part.clone(), donor_drawing_xml.into_bytes());
            replacements.insert(drawing_rels_part, drawing_rels_xml.into_bytes());
            replacements.insert(sheet_rels_part, sheet_rels_xml.into_bytes());
            replacements.insert(sheet_part.clone(), updated_sheet.into_bytes());
        }
    }
    Ok(outcome)
}

/// `chart` as an export message names it when the donor cannot render it.
fn unwritten_chart(
    model_id: &str,
    chart: &crate::storage::spreadsheet_model::SpreadsheetChartRow,
    reason: String,
) -> super::xlsx_chart::UnwrittenChart {
    super::xlsx_chart::UnwrittenChart {
        sheet: chart.state.sheet_name.clone(),
        anchor: chart.state.anchor_cell.clone(),
        kept_as_imported: is_imported_chart_id(model_id, &chart.state.id),
        reason,
    }
}

/// A retained chart part with new references spliced in, and the series
/// formulas it kept as written.
struct SplicedChart {
    xml: String,
    kept: Vec<String>,
}

/// The imported chart part `xml` with the model's references spliced into
/// its formulas (`<c:f>`, `c15:sqref`), when references are all that tells
/// the model's spec from the imported one: ranges that moved with their
/// cells, renamed sheets. Formula text matching an imported reference takes
/// the model's (Excel writes a shared category range once per series), and
/// every other formula is kept and returned. `None`, so the chart is
/// redrawn from the model, when the specs differ in anything else, one
/// imported reference would map two ways, or a changed reference is not in
/// the part.
fn splice_chart_references(
    xml: &str,
    imported: &crate::spreadsheet::ops::SpreadsheetChartSpec,
    model: &crate::spreadsheet::ops::SpreadsheetChartSpec,
) -> SurgeryResult<Option<SplicedChart>> {
    let references = |spec: &crate::spreadsheet::ops::SpreadsheetChartSpec| {
        let mut found = Vec::new();
        spec.clone()
            .for_each_reference_mut(|reference| found.push(reference.clone()));
        found
    };
    let (from, to) = (references(imported), references(model));
    if from.len() != to.len() {
        return Ok(None);
    }
    let mut moved = imported.clone();
    let mut next = to.iter();
    moved.for_each_reference_mut(|reference| {
        if let Some(new) = next.next() {
            reference.clone_from(new);
        }
    });
    if moved != *model {
        return Ok(None);
    }
    let mut mapping: HashMap<&str, &str> = HashMap::new();
    for (old, new) in from.iter().zip(&to) {
        if mapping
            .insert(old, new)
            .is_some_and(|previous| previous != new)
        {
            return Ok(None);
        }
    }
    mapping.retain(|old, new| old != new);
    let mut applied: HashSet<&str> = HashSet::new();
    let mut kept = Vec::new();
    let spliced = renames::rewrite_formula_sites(xml, &mut |site, text| {
        if site != renames::Site::Formula {
            return None;
        }
        match mapping.get_key_value(text.trim()) {
            Some((old, new)) => {
                applied.insert(old);
                Some(new.to_string())
            }
            None => {
                kept.push(text.to_string());
                None
            }
        }
    })?;
    if applied.len() != mapping.len() {
        return Ok(None);
    }
    Ok(Some(SplicedChart {
        xml: spliced.unwrap_or_else(|| xml.to_string()),
        kept,
    }))
}

fn current_package_text(
    name: &str,
    parts: &[PackagePart],
    replacements: &BTreeMap<String, Vec<u8>>,
) -> SurgeryResult<String> {
    if let Some(bytes) = replacements.get(name) {
        return Ok(String::from_utf8(bytes.clone())?);
    }
    parts
        .iter()
        .find(|part| part.name == name)
        .ok_or_else(|| format!("Retained package part {name} is missing"))?
        .text()
}

/// Locate complete XML elements by local name without changing surrounding
/// bytes. Offsets come from the parser, not from a guessed namespace prefix.
fn drawing_element_spans(xml: &str, names: &[&[u8]]) -> SurgeryResult<Vec<std::ops::Range<usize>>> {
    let mut reader = Reader::from_str(xml);
    let mut active = None;
    let mut depth = 0usize;
    let mut spans = Vec::new();
    loop {
        let start = reader.buffer_position() as usize;
        match reader.read_event()? {
            Event::Start(element) => {
                if active.is_some() {
                    depth += 1;
                } else if names.contains(&element.local_name().as_ref()) {
                    active = Some(start);
                    depth = 1;
                }
            }
            Event::Empty(element)
                if active.is_none() && names.contains(&element.local_name().as_ref()) =>
            {
                spans.push(start..reader.buffer_position() as usize);
            }
            Event::End(_) if active.is_some() => {
                depth -= 1;
                if depth == 0 {
                    spans.push(active.take().unwrap()..reader.buffer_position() as usize);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(spans)
}

/// DrawingML prefixes a donor anchor uses, declared on the anchor itself so it
/// stays well-formed inside a drawing whose root binds only `xdr`.
const DRAWING_ANCHOR_XMLNS: &str = " xmlns:xdr=\"http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing\" xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\"";

fn declare_anchor_prefixes(fragment: &str) -> SurgeryResult<String> {
    let mut out = fragment.to_string();
    let anchors = drawing_element_spans(
        fragment,
        &[b"twoCellAnchor", b"oneCellAnchor", b"absoluteAnchor"],
    )?;
    // Back to front, so earlier offsets stay valid.
    for span in anchors.into_iter().rev() {
        let tag_end = span.start
            + fragment[span]
                .find('>')
                .ok_or("Donor chart anchor is malformed")?;
        out.insert_str(tag_end, DRAWING_ANCHOR_XMLNS);
    }
    Ok(out)
}

fn drawing_chart_anchor_span(
    xml: &str,
    relationship_id: &str,
) -> SurgeryResult<std::ops::Range<usize>> {
    let mut matches = Vec::new();
    for span in drawing_element_spans(
        xml,
        &[b"twoCellAnchor", b"oneCellAnchor", b"absoluteAnchor"],
    )? {
        let mut reader = Reader::from_str(&xml[span.clone()]);
        loop {
            match reader.read_event()? {
                Event::Start(element) | Event::Empty(element)
                    if element.local_name().as_ref() == b"chart" =>
                {
                    for attribute in element.attributes() {
                        let attribute = attribute?;
                        if attribute.key.as_ref() == b"r:id"
                            && attribute_value(&attribute)? == relationship_id
                        {
                            matches.push(span.clone());
                        }
                    }
                }
                Event::Eof => break,
                _ => {}
            }
        }
    }
    if matches.len() != 1 {
        return Err(format!(
            "Expected one chart anchor for {relationship_id}, found {}",
            matches.len()
        )
        .into());
    }
    Ok(matches.remove(0))
}

fn replace_imported_chart_anchor(
    existing: &str,
    existing_rel: &str,
    donor: &str,
    donor_rel: &str,
) -> SurgeryResult<String> {
    let old_span = drawing_chart_anchor_span(existing, existing_rel)?;
    let donor_span = drawing_chart_anchor_span(donor, donor_rel)?;
    let mut anchor = remap_relationship_ids(
        &donor[donor_span],
        &HashMap::from([(donor_rel.to_string(), existing_rel.to_string())]),
    );
    // Retain the existing drawing object's identity (and accessibility text)
    // instead of reusing the donor's id, which could collide with an image.
    let old_identity = drawing_element_spans(&existing[old_span.clone()], &[b"cNvPr"])?;
    let new_identity = drawing_element_spans(&anchor, &[b"cNvPr"])?;
    if let (Some(old), Some(new)) = (old_identity.first(), new_identity.first()) {
        anchor.replace_range(
            new.clone(),
            &existing[old_span.start + old.start..old_span.start + old.end],
        );
    }
    let anchor = declare_anchor_prefixes(&anchor)?;
    let mut result = existing.to_string();
    result.replace_range(old_span, &anchor);
    Ok(result)
}

/// Render the model's charts in a fresh donor workbook whose sheets carry
/// the model's names and the cells the chart ranges cover (projection
/// values), so the saved chart XML embeds fresh `c:numCache` data. Returns
/// the donor package bytes.
fn render_donor_workbook(
    model_sheets: &[ModelSheet],
    charts_by_sheet: &[SheetCharts],
) -> SurgeryResult<Vec<u8>> {
    let mut workbook = rust_xlsxwriter::Workbook::new();
    for sheet in model_sheets {
        workbook
            .add_worksheet()
            .set_name(&sheet.name)
            .map_err(|error| format!("Donor sheet '{}' rejected: {error}", sheet.name))?;
    }

    // Cells covered by chart ranges, typed like the sheet rebuild types
    // them, so caches match what the rebuilt sheetData holds.
    for entry in charts_by_sheet {
        for chart in &entry.charts {
            let mut references = Vec::new();
            let mut spec = chart.state.spec.clone();
            spec.for_each_reference_mut(|reference| references.push(reference.clone()));
            for reference in references {
                let Some((sheet_name, range)) =
                    crate::spreadsheet::ops::split_sheet_qualified_ref(&reference)
                else {
                    continue;
                };
                let Some(sheet) = model_sheets
                    .iter()
                    .find(|sheet| sheet.name.eq_ignore_ascii_case(&sheet_name))
                else {
                    continue;
                };
                let Some(((c1, r1), (c2, r2))) = parse_a1_range(range) else {
                    continue;
                };
                let (col_low, col_high) = (c1.min(c2), c1.max(c2));
                let (row_low, row_high) = (r1.min(r2), r1.max(r2));
                let worksheet = workbook
                    .worksheet_from_name(&sheet.name)
                    .map_err(|error| format!("Donor sheet lookup failed: {error}"))?;
                for cell in &sheet.cells {
                    let (row, col) = (cell.row as usize, cell.col as usize);
                    if row < row_low || row > row_high || col < col_low || col > col_high {
                        continue;
                    }
                    write_donor_cell(worksheet, cell)
                        .map_err(|error| format!("Donor cell write failed: {error}"))?;
                }
            }
        }
    }

    for entry in charts_by_sheet {
        let sheet = &model_sheets[entry.sheet_index];
        for chart in &entry.charts {
            let mapped = super::xlsx_chart::xlsx_chart_from_spec(
                &chart.state.spec,
                chart.state.width_px,
                chart.state.height_px,
            )?;
            let (col, row) = parse_cell_ref(&chart.state.anchor_cell)
                .ok_or_else(|| format!("Chart {} has a bad anchor", chart.state.id))?;
            workbook
                .worksheet_from_name(&sheet.name)
                .map_err(|error| format!("Donor sheet lookup failed: {error}"))?
                .insert_chart((row - 1) as u32, (col - 1) as u16, &mapped)
                .map_err(|error| format!("Donor chart insert failed: {error}"))?;
        }
    }

    workbook
        .save_to_buffer()
        .map_err(|error| format!("Donor workbook save failed: {error}").into())
}

fn write_donor_cell(
    worksheet: &mut rust_xlsxwriter::Worksheet,
    cell: &ModelCell,
) -> Result<(), rust_xlsxwriter::XlsxError> {
    let (row, col) = (cell.row - 1, (cell.col - 1) as u16);
    match &cell.value_json {
        Some(Value::Number(number)) => {
            worksheet.write_number(row, col, number.as_f64().unwrap_or(0.0))?;
        }
        Some(Value::Bool(boolean)) => {
            worksheet.write_boolean(row, col, *boolean)?;
        }
        Some(Value::String(text)) if is_plain_number(text) => {
            worksheet.write_number(row, col, text.trim().parse::<f64>().unwrap_or(0.0))?;
        }
        Some(Value::String(text)) => {
            worksheet.write_string(row, col, text)?;
        }
        _ if is_plain_number(&cell.display) => {
            worksheet.write_number(row, col, cell.display.trim().parse::<f64>().unwrap_or(0.0))?;
        }
        _ if !cell.display.is_empty() => {
            worksheet.write_string(row, col, &cell.display)?;
        }
        _ => {}
    }
    Ok(())
}

/// First free N for a `{prefix}N{suffix}` part name.
fn next_numbered_part(parts: &[PackagePart], prefix: &str, suffix: &str) -> u32 {
    parts
        .iter()
        .filter_map(|part| {
            part.name
                .strip_prefix(prefix)?
                .strip_suffix(suffix)?
                .parse::<u32>()
                .ok()
        })
        .max()
        .unwrap_or(0)
        + 1
}

/// Resolve a target relative to `base_part`'s directory
/// ("xl/worksheets/sheet1.xml" + "../drawings/drawing1.xml" ->
/// "xl/drawings/drawing1.xml").
fn resolve_part_relative_target(base_part: &str, target: &str) -> String {
    if let Some(absolute) = target.strip_prefix('/') {
        return absolute.to_string();
    }
    let mut segments: Vec<&str> = base_part.split('/').collect();
    segments.pop(); // the file name
    for segment in target.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            other => segments.push(other),
        }
    }
    segments.join("/")
}

/// `r:id` of a worksheet's `<drawing>` element, if it has one.
fn existing_drawing_rel_id(sheet_xml: &str) -> Option<String> {
    let drawing = qualified::root_child(sheet_xml, "drawing").ok().flatten()?;
    let tag = &sheet_xml[drawing.open];
    let id_start = tag.find("r:id=\"")? + "r:id=\"".len();
    let id_len = tag[id_start..].find('"')?;
    Some(tag[id_start..id_start + id_len].to_string())
}

fn empty_relationships_xml() -> String {
    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
     <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
     </Relationships>"
        .to_string()
}

/// First free `rIdN` in a rels part.
fn next_relationship_id_number(rels_xml: &str) -> SurgeryResult<u32> {
    Ok(parse_relationship_targets(rels_xml)?
        .keys()
        .filter_map(|id| id.strip_prefix("rId")?.parse::<u32>().ok())
        .max()
        .unwrap_or(0)
        + 1)
}

/// The anchor elements of a drawing part: everything between the `<xdr:wsDr>`
/// open tag and its close tag.
fn drawing_anchors_fragment(drawing_xml: &str) -> SurgeryResult<String> {
    let start = drawing_xml
        .find("<xdr:wsDr")
        .ok_or("drawing part has no xdr:wsDr element")?;
    let open_end = start
        + drawing_xml[start..]
            .find('>')
            .ok_or("drawing wsDr open tag is unterminated")?;
    let close = drawing_xml
        .rfind("</xdr:wsDr>")
        .ok_or("drawing wsDr element is unterminated")?;
    if close < open_end {
        return Err("drawing wsDr element is malformed".into());
    }
    Ok(drawing_xml[open_end + 1..close].to_string())
}

/// Elements that must follow `<drawing>` in the worksheet schema sequence.
fn follows_worksheet_drawing(name: &[u8]) -> bool {
    matches!(
        name,
        b"legacyDrawing"
            | b"legacyDrawingHF"
            | b"drawingHF"
            | b"picture"
            | b"oleObjects"
            | b"controls"
            | b"webPublishItems"
            | b"tableParts"
            | b"extLst"
    )
}

/// Insert a worksheet `<drawing r:id=.../>` element at its schema position:
/// before the first TOP-LEVEL element that must follow it, or before
/// `</worksheet>` when none are present. Depth-aware on purpose: the
/// follower names also appear NESTED — a data-bar conditional format holds
/// an `<extLst>` inside its `<cfRule>` — and a substring search would put
/// the drawing inside that rule (schema-invalid; Excel's repair dialog).
/// Any parse failure is an error, which sends the caller to the
/// rebuilt-workbook fallback instead of shipping a corrupt sheet.
fn insert_worksheet_drawing_element(
    sheet_xml: &str,
    drawing_element: &str,
) -> SurgeryResult<String> {
    insert_worksheet_element(sheet_xml, drawing_element, follows_worksheet_drawing)
}

/// Insert a top-level worksheet element before the first top-level element
/// `follows` names, or before `</worksheet>` (see
/// `insert_worksheet_drawing_element`).
fn insert_worksheet_element(
    sheet_xml: &str,
    new_element: &str,
    follows: fn(&[u8]) -> bool,
) -> SurgeryResult<String> {
    let mut reader = Reader::from_str(sheet_xml);
    let mut depth = 0usize;
    let position = loop {
        // The reader sits at the boundary after the previous event, so the
        // next tag event starts at the first `<` at or past this offset
        // (anything before it would have been its own text event).
        let before = reader.buffer_position() as usize;
        let tag_start = || -> SurgeryResult<usize> {
            sheet_xml[before..]
                .find('<')
                .map(|offset| before + offset)
                .ok_or_else(|| "worksheet insertion point is not at a tag".into())
        };
        match reader.read_event()? {
            Event::Start(element) => {
                if depth == 1 && follows(element.local_name().as_ref()) {
                    break tag_start()?;
                }
                depth += 1;
            }
            Event::Empty(element) => {
                if depth == 1 && follows(element.local_name().as_ref()) {
                    break tag_start()?;
                }
            }
            Event::End(element) => {
                depth = depth
                    .checked_sub(1)
                    .ok_or("worksheet close tags are unbalanced")?;
                if depth == 0 && element.local_name().as_ref() == b"worksheet" {
                    break tag_start()?;
                }
            }
            Event::Eof => return Err("worksheet part has no </worksheet> close tag".into()),
            _ => {}
        }
    };
    // The new element carries the prefix the worksheet element does.
    let prefix = qualified::root(sheet_xml, "worksheet")?
        .map(|worksheet| worksheet.prefix)
        .unwrap_or_default();
    let new_element = qualified::qualify(new_element, &prefix)?;
    Ok(format!(
        "{}{new_element}{}",
        &sheet_xml[..position],
        &sheet_xml[position..]
    ))
}

/// Rewrite every `r:id="..."` in one pass through the map (chart anchors
/// reference their chart part via `r:id`), so chained renumberings
/// (rId1->rId2 while rId2->rId3) cannot double-apply.
fn remap_relationship_ids(fragment: &str, map: &HashMap<String, String>) -> String {
    let mut result = String::with_capacity(fragment.len());
    let mut cursor = 0;
    while let Some(found) = fragment[cursor..].find("r:id=\"") {
        let value_start = cursor + found + "r:id=\"".len();
        result.push_str(&fragment[cursor..value_start]);
        let Some(value_len) = fragment[value_start..].find('"') else {
            cursor = value_start;
            break;
        };
        let value = &fragment[value_start..value_start + value_len];
        result.push_str(map.get(value).map(String::as_str).unwrap_or(value));
        cursor = value_start + value_len;
    }
    result.push_str(&fragment[cursor..]);
    result
}

// ── Workbook wiring ────────────────────────────────────────────────

/// One `<sheet>` entry from xl/workbook.xml, in workbook order, with every
/// attribute preserved so a rewritten element keeps visibility state.
struct PackageSheet {
    name: String,
    relationship_id: String,
    /// All attributes in document order (`name`, `sheetId`, `r:id`, ...).
    attrs: Vec<(String, String)>,
    /// Resolved worksheet part name; filled in after the rels parse.
    part_name: String,
}

fn parse_workbook_sheets(workbook_xml: &str) -> SurgeryResult<Vec<PackageSheet>> {
    let mut reader = NsReader::from_str(workbook_xml);
    let mut sheets = Vec::new();
    loop {
        match reader.read_event()? {
            Event::Start(element) | Event::Empty(element)
                if element.local_name().as_ref() == b"sheet" =>
            {
                let mut name = None;
                let mut relationship_id = None;
                let mut attrs = Vec::new();
                for attribute in element.attributes() {
                    let attribute = attribute?;
                    let key = String::from_utf8_lossy(attribute.key.as_ref()).into_owned();
                    let value = attribute_value(&attribute)?;
                    match attribute.key.as_ref() {
                        b"name" => name = Some(value.clone()),
                        _ if matches!(
                            reader.resolver().resolve_attribute(attribute.key),
                            (ResolveResult::Bound(namespace), local)
                                if local.as_ref() == b"id" && matches!(namespace.as_ref(),
                                    b"http://schemas.openxmlformats.org/officeDocument/2006/relationships"
                                    | b"http://purl.oclc.org/ooxml/officeDocument/relationships")
                        ) =>
                        {
                            relationship_id = match relationship_id {
                                Some(_) => {
                                    return Err(
                                        "workbook.xml sheet has multiple relationship IDs".into()
                                    )
                                }
                                None => Some(value.clone()),
                            };
                        }
                        _ => {}
                    }
                    attrs.push((key, value));
                }
                let (Some(name), Some(relationship_id)) = (name, relationship_id) else {
                    return Err("workbook.xml sheet element lacks name or r:id".into());
                };
                sheets.push(PackageSheet {
                    name,
                    relationship_id,
                    attrs,
                    part_name: String::new(),
                });
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if sheets.is_empty() {
        return Err("workbook.xml declares no sheets".into());
    }
    Ok(sheets)
}

fn serialize_attributes(attrs: &[(String, String)]) -> String {
    let mut xml = String::new();
    for (name, value) in attrs {
        xml.push(' ');
        xml.push_str(name);
        xml.push_str("=\"");
        xml.push_str(&escape_xml(value));
        xml.push('"');
    }
    xml
}

/// Re-serialize an original `<sheet>` element with its name replaced;
/// every other attribute (sheetId, r:id, state) survives in document order.
fn serialize_sheet_element(attrs: &[(String, String)], name: &str) -> String {
    let updated: Vec<(String, String)> = attrs
        .iter()
        .map(|(key, value)| {
            if key == "name" {
                (key.clone(), name.to_string())
            } else {
                (key.clone(), value.clone())
            }
        })
        .collect();
    format!("<sheet{}/>", serialize_attributes(&updated))
}

/// Swap the children of workbook.xml's `<sheets>` element, keeping its open
/// tag (and any attributes on it) verbatim.
fn replace_sheets_block(workbook_xml: &str, sheet_elements: &str) -> SurgeryResult<String> {
    let sheets = qualified::root_child(workbook_xml, "sheets")?
        .ok_or("workbook.xml has no sheets element")?;
    let close = sheets
        .close
        .as_ref()
        .ok_or("workbook.xml sheets element is empty")?;
    let sheet_elements = qualified::qualify(sheet_elements, &sheets.prefix)?;
    Ok(format!(
        "{}{sheet_elements}{}",
        &workbook_xml[..sheets.open.end],
        &workbook_xml[close.start..]
    ))
}

/// Rewrite `definedName` elements after sheet-set surgery. A sheet-scoped
/// defined name binds to its sheet by INDEX into workbook.xml's `<sheets>`
/// order (`localSheetId`), so deleting, reordering, or inserting sheets
/// silently rebinds every name scoped to a later sheet unless the index is
/// remapped. `old_to_new` maps original `<sheets>` positions to rewritten
/// positions; a name scoped to a position with no mapping (its sheet was
/// deleted) is dropped, which is what Excel itself does when the sheet
/// goes. Names without `localSheetId` are workbook-global and survive
/// verbatim. Sheets added since import have no old position and no
/// retained names, so they never appear on the left of the map; the
/// model's names for them (a copy's) come from `add_scoped_defined_names`.
fn remap_defined_names(
    workbook_xml: &str,
    old_to_new: &HashMap<usize, usize>,
) -> SurgeryResult<String> {
    let mut result = String::with_capacity(workbook_xml.len());
    let mut cursor = 0;
    for name in qualified::root_grandchildren(workbook_xml, "definedName")? {
        // Workbook-global, or an index that does not parse: left as found.
        let Some((value, old_index)) = index_attribute(workbook_xml, &name.open, "localSheetId=\"")
        else {
            continue;
        };
        match old_to_new.get(&old_index) {
            Some(new_index) => {
                result.push_str(&workbook_xml[cursor..value.start]);
                result.push_str(&new_index.to_string());
                cursor = value.end;
            }
            // Scoped to a deleted sheet: drop the name.
            None => {
                result.push_str(&workbook_xml[cursor..name.open.start]);
                cursor = name.end();
            }
        }
    }
    result.push_str(&workbook_xml[cursor..]);
    // Dropping every name can leave an empty container behind; Excel writes
    // no <definedNames> element at all in that case, so neither do we.
    if let Some(container) = qualified::root_child(&result, "definedNames")? {
        if let Some(close) = &container.close {
            if close.start == container.open.end {
                result.replace_range(container.open.start..close.end, "");
            }
        }
    }
    Ok(result)
}

/// Write the same scoped absolute references that supplied the calculated cells.
/// The engine has already applied every operation (including undo) in order.
fn sync_structural_names(
    xml: &str,
    names: &[SpreadsheetNamedRange],
    moved: &HashSet<String>,
    warnings: &mut Vec<KeptAnchorWarning>,
) -> SurgeryResult<String> {
    let sheets = parse_workbook_sheets(xml)?;
    let projected: HashMap<_, _> = names
        .iter()
        .map(|n| {
            (
                (n.name.as_str(), n.scope_sheet_name.as_deref()),
                n.range_ref.as_str(),
            )
        })
        .collect();
    let mut resolved = HashSet::new();
    let mut retained = HashSet::new();
    let mut output = String::with_capacity(xml.len());
    let mut cursor = 0;
    for node in qualified::root_grandchildren(xml, "definedName")? {
        let attrs = start_tag_attributes(&xml[node.open.clone()])?;
        let Some(name) = attribute(&attrs, "name") else {
            continue;
        };
        let Some(close) = node.close else { continue };
        let content = node.open.end..close.start;
        let formula = quick_xml::escape::unescape(&xml[content.clone()])?;
        let replacement = (|| {
            let target = super::xlsx_import::absolute_name_target(&formula)?;
            if name.starts_with("_xlnm.") || !moved.contains(&target.to_lowercase()) {
                return None;
            }
            let scope = match attribute(&attrs, "localSheetId") {
                Some(index) => Some(sheets.get(index.parse::<usize>().ok()?)?.name.as_str()),
                None => None,
            };
            projected.get(&(name, scope)).copied()
        })();
        if let Some(current) = replacement {
            resolved.insert(name.to_owned());
            if current != formula {
                output.push_str(&xml[cursor..content.start]);
                output.push_str(&escape_xml(current));
                cursor = content.end;
            }
        } else {
            retained.insert(name.to_owned());
        }
    }
    output.push_str(&xml[cursor..]);
    // Warnings do not carry scope. Keep one if a same-named local definition
    // was outside the modeled subset.
    warnings.retain(|w| {
        w.anchor != KeptAnchor::DefinedName
            || !resolved.contains(&w.subject)
            || retained.contains(&w.subject)
    });
    Ok(output)
}

/// The value of a sheet-index attribute (`marker` is `name="`) in the start
/// tag at `open`: where its digits sit in `xml`, and the index they spell.
fn index_attribute(
    xml: &str,
    open: &std::ops::Range<usize>,
    marker: &str,
) -> Option<(std::ops::Range<usize>, usize)> {
    let start = open.start + xml[open.clone()].find(marker)? + marker.len();
    let end = start + xml[start..open.end].find('"')?;
    Some((start..end, xml[start..end].parse().ok()?))
}

/// `<workbook>` children the schema puts after `<definedNames>`, in order.
const WORKBOOK_CHILDREN_AFTER_DEFINED_NAMES: [&str; 10] = [
    "calcPr",
    "oleSize",
    "customWorkbookViews",
    "pivotCaches",
    "smartTagPr",
    "smartTagTypes",
    "webPublishing",
    "fileRecoveryPr",
    "webPublishObjects",
    "extLst",
];

/// Write the model's names scoped to sheets added since import, each with
/// its sheet's position in the rewritten `<sheets>` order as
/// `localSheetId`. Every model name comes from this package's
/// `<definedNames>`, so the container exists unless the remap emptied and
/// removed it; then a new one goes where the schema puts it.
fn add_scoped_defined_names(
    workbook_xml: &str,
    names: &[SpreadsheetNamedRange],
    added_sheets: &[(usize, &str)],
) -> SurgeryResult<String> {
    let elements: String = names
        .iter()
        .filter_map(|name| {
            let scope = name.scope_sheet_name.as_deref()?;
            let (position, _) = added_sheets.iter().find(|(_, sheet)| *sheet == scope)?;
            Some(format!(
                "<definedName name=\"{}\" localSheetId=\"{position}\"{}>{}</definedName>",
                escape_xml(&name.name),
                if name.hidden { " hidden=\"1\"" } else { "" },
                escape_xml(&name.range_ref)
            ))
        })
        .collect();
    if elements.is_empty() {
        return Ok(workbook_xml.to_string());
    }
    if let Some(container) = qualified::root_child(workbook_xml, "definedNames")? {
        let prefix = &container.prefix;
        let elements = qualified::qualify(&elements, prefix)?;
        return Ok(match &container.close {
            Some(close) => format!(
                "{}{elements}{}",
                &workbook_xml[..close.start],
                &workbook_xml[close.start..]
            ),
            // `<definedNames/>`: opened to take the names.
            None => format!(
                "{}<{prefix}definedNames>{elements}</{prefix}definedNames>{}",
                &workbook_xml[..container.open.start],
                &workbook_xml[container.open.end..]
            ),
        });
    }
    let root =
        qualified::root(workbook_xml, "workbook")?.ok_or("workbook.xml has no workbook element")?;
    let container = format!("<definedNames>{elements}</definedNames>");
    let container = qualified::qualify(&container, &root.prefix)?;
    let mut next_child = None;
    for child in WORKBOOK_CHILDREN_AFTER_DEFINED_NAMES {
        if let Some(found) = qualified::root_child(workbook_xml, child)? {
            next_child =
                Some(next_child.map_or(found.open.start, |at: usize| at.min(found.open.start)));
        }
    }
    // The root's end tag is the last one of its name.
    let position = match next_child {
        Some(position) => position,
        None => workbook_xml
            .rfind(&format!("</{}workbook", root.prefix))
            .ok_or("workbook.xml has no closing workbook tag")?,
    };
    Ok(format!(
        "{}{container}{}",
        &workbook_xml[..position],
        &workbook_xml[position..]
    ))
}

/// Rewrite `activeTab` on every `<workbookView>` after a `<sheets>`
/// rewrite: the attribute indexes the `<sheets>` order, so a rewritten
/// order must remap it or the saved selection points at the wrong sheet.
/// An active sheet that was deleted drops to 0 — Excel's default when the
/// attribute is absent. Elements without the attribute are untouched.
fn remap_active_tab(
    workbook_xml: &str,
    old_to_new: &HashMap<usize, usize>,
) -> SurgeryResult<String> {
    let mut result = String::with_capacity(workbook_xml.len());
    let mut cursor = 0;
    for view in qualified::root_grandchildren(workbook_xml, "workbookView")? {
        let Some((value, old_index)) = index_attribute(workbook_xml, &view.open, "activeTab=\"")
        else {
            continue;
        };
        let new_index = old_to_new.get(&old_index).copied().unwrap_or(0);
        result.push_str(&workbook_xml[cursor..value.start]);
        result.push_str(&new_index.to_string());
        cursor = value.end;
    }
    result.push_str(&workbook_xml[cursor..]);
    Ok(result)
}

fn attribute<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

/// First free N for a generated `xl/worksheets/sheetN.xml` part name.
fn next_worksheet_part_number(parts: &[PackagePart]) -> u32 {
    parts
        .iter()
        .filter_map(|part| {
            part.name
                .strip_prefix("xl/worksheets/sheet")?
                .strip_suffix(".xml")?
                .parse::<u32>()
                .ok()
        })
        .max()
        .unwrap_or(0)
        + 1
}

/// The rels part that describes `part_name`
/// ("xl/worksheets/sheet2.xml" -> "xl/worksheets/_rels/sheet2.xml.rels").
fn part_rels_name(part_name: &str) -> Option<String> {
    let (dir, file) = part_name.rsplit_once('/')?;
    Some(format!("{dir}/_rels/{file}.rels"))
}

fn insert_before(xml: &str, marker: &str, insertion: &str) -> SurgeryResult<String> {
    let position = xml
        .find(marker)
        .ok_or_else(|| format!("XML has no {marker} to insert before"))?;
    Ok(format!(
        "{}{insertion}{}",
        &xml[..position],
        &xml[position..]
    ))
}

fn parse_relationship_targets(rels_xml: &str) -> SurgeryResult<HashMap<String, String>> {
    Ok(parse_relationships(rels_xml)?
        .into_iter()
        .map(|relationship| (relationship.id, relationship.target))
        .collect())
}

/// One `<Relationship>` of a rels part.
struct Relationship {
    id: String,
    kind: String,
    target: String,
    external: bool,
}

fn parse_relationships(rels_xml: &str) -> SurgeryResult<Vec<Relationship>> {
    let mut reader = Reader::from_str(rels_xml);
    let mut relationships = Vec::new();
    loop {
        match reader.read_event()? {
            Event::Start(element) | Event::Empty(element)
                if element.local_name().as_ref() == b"Relationship" =>
            {
                let mut id = None;
                let mut kind = String::new();
                let mut target = None;
                let mut external = false;
                for attribute in element.attributes() {
                    let attribute = attribute?;
                    match attribute.key.as_ref() {
                        b"Id" => id = Some(attribute_value(&attribute)?),
                        b"Type" => kind = attribute_value(&attribute)?,
                        b"Target" => target = Some(attribute_value(&attribute)?),
                        b"TargetMode" => external = attribute_value(&attribute)? == "External",
                        _ => {}
                    }
                }
                if let (Some(id), Some(target)) = (id, target) {
                    relationships.push(Relationship {
                        id,
                        kind,
                        target,
                        external,
                    });
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(relationships)
}

/// A worksheet's internal relationships as (Id, Type, resolved part name).
fn sheet_relationships(
    parts: &[PackagePart],
    sheet_part: &str,
) -> SurgeryResult<Vec<(String, String, String)>> {
    let Some(rels_name) = part_rels_name(sheet_part) else {
        return Ok(Vec::new());
    };
    let Some(rels) = parts.iter().find(|part| part.name == rels_name) else {
        return Ok(Vec::new());
    };
    Ok(parse_relationships(std::str::from_utf8(&rels.bytes()?)?)?
        .into_iter()
        .filter(|relationship| !relationship.external)
        .map(|relationship| {
            let part = resolve_part_relative_target(sheet_part, &relationship.target);
            (relationship.id, relationship.kind, part)
        })
        .collect())
}

// ── Worksheet rebuild ──────────────────────────────────────────────

/// One cell of the package's worksheet. A large sheet holds millions, most
/// of them blank and styled, so what few cells carry is boxed: the record
/// stays small for the many that carry none of it.
struct OriginalCell {
    style: Option<String>,
    cell_type: Option<String>,
    data_table_formula: Option<Box<str>>,
    /// The cell's array formula as the package wrote it.
    array_formula: Option<Box<OriginalArrayFormula>>,
    cached_value: String,
    /// The cell's inline string item, when re-serializing it from the
    /// model could change it: a rich one (runs or phonetic text), or one
    /// holding `_xHHHH_` escapes.
    retained_inline: Option<Box<RetainedInline>>,
    /// False once the ledger wrote the cell: Excel drops a cell's runs when
    /// it is retyped, even with the same text. Until then the cell keeps
    /// its original string item.
    keeps_string_item: bool,
    /// False once the ledger wrote or restyled the cell. Until then the
    /// cell keeps the style index the package gave it.
    keeps_style: bool,
}

/// An array formula (`<f t="array" ref="…">`) as the package wrote it. The
/// model holds only its text, so a cell re-serialized from the model alone
/// would become an ordinary formula, which Excel evaluates differently.
struct OriginalArrayFormula {
    /// The element's open tag, attributes verbatim.
    open_tag: String,
    /// Its text, decoded, without a leading `=`.
    text: String,
    /// The cell that held it. `ref` names cells, so the tag is only true
    /// while the formula stays there.
    cell: String,
    /// The cell's `cm` attribute: its index into the package's cell
    /// metadata, which is what marks the formula as a dynamic array. It
    /// goes with the tag, or Excel reads a fixed-size array formula.
    cell_metadata: Option<String>,
}

impl OriginalArrayFormula {
    /// This array formula, when `formula` at `cell` is still it.
    fn unchanged_at(&self, cell: &str, formula: &str) -> Option<&Self> {
        let unchanged = self.cell == cell && self.text == formula.trim_start_matches('=');
        unchanged.then_some(self)
    }
}

/// The `<f …>` tag for a formula cell. `kept` is the file's own array tag
/// while the formula is unchanged, and `fills` the range the model records
/// the formula as filling.
///
/// A formula that fills other cells is written as an array formula over
/// them: written plain, its results would be saved as unrelated constants,
/// Excel would show one value, and a reopen would find the formula blocked
/// by its own results. The file's tag is kept as written while its range
/// still covers the cells filled, and has only its range replaced when the
/// formula now reaches past it.
fn formula_open_tag<'a>(kept: Option<&'a str>, fills: Option<&str>) -> Cow<'a, str> {
    match (kept, fills) {
        (Some(tag), Some(range)) if !array_tag_covers(tag, range) => {
            Cow::Owned(array_tag_with_range(tag, range))
        }
        (Some(tag), _) => Cow::Borrowed(tag),
        (None, Some(range)) => Cow::Owned(format!("<f t=\"array\" ref=\"{range}\">")),
        (None, None) => Cow::Borrowed("<f>"),
    }
}

/// Where the value of an open tag's `ref` attribute lies in the tag.
fn array_tag_range(tag: &str) -> Option<std::ops::Range<usize>> {
    let name_at = tag.find(" ref=")?;
    let value_at = name_at + " ref=".len() + 1;
    let quote = *tag.as_bytes().get(value_at - 1)?;
    if quote != b'"' && quote != b'\'' {
        return None;
    }
    let length = tag[value_at..].find(quote as char)?;
    Some(value_at..value_at + length)
}

/// Whether the range an array tag declares holds every cell of `range`.
fn array_tag_covers(tag: &str, range: &str) -> bool {
    let declared = array_tag_range(tag).and_then(|at| parse_a1_range(&tag[at]));
    match (declared, parse_a1_range(range)) {
        (Some((first, last)), Some((filled_first, filled_last))) => {
            first.0 <= filled_first.0
                && first.1 <= filled_first.1
                && last.0 >= filled_last.0
                && last.1 >= filled_last.1
        }
        _ => false,
    }
}

/// `tag` declaring `range`. A tag with no range to replace is written
/// afresh: what it declared cannot be kept.
fn array_tag_with_range(tag: &str, range: &str) -> String {
    match array_tag_range(tag) {
        Some(at) => format!("{}{range}{}", &tag[..at.start], &tag[at.end..]),
        None => format!("<f t=\"array\" ref=\"{range}\">"),
    }
}

/// An inline string item as written, with the text a model may hold for
/// it: the import's decoded text, or the undecoded text an import before
/// 2026-10 stored (`None` when the item holds no escape).
struct RetainedInline {
    xml: String,
    text: String,
    undecoded: Option<String>,
}

#[derive(Default)]
struct OriginalSheetData {
    /// Keyed by ORIGINAL position, as 1-based (column, row).
    cells: HashMap<(u32, u32), OriginalCell>,
    /// Row attributes (minus `r` and the `spans` load hint) keyed by
    /// ORIGINAL row number, so heights and outline state survive the
    /// rebuild — remapped to current rows before emission.
    row_attrs: HashMap<u32, Vec<(String, String)>>,
}

fn parse_original_sheet_data(sheet_xml: &str) -> SurgeryResult<OriginalSheetData> {
    let mut reader = Reader::from_str(sheet_xml);
    let mut in_sheet_data = false;
    let mut cells = HashMap::new();
    let mut row_attrs = HashMap::new();
    // The importer's tracker, so an omitted `row@r`/`c@r` resolves to the
    // same address here as in the model.
    let mut position = super::xlsx_import::WorksheetPosition::default();
    let mut current_cell: Option<(u32, u32)> = None;
    let mut in_value = false;
    let mut array_formula: Option<OriginalArrayFormula> = None;
    let mut current_cell_metadata: Option<String> = None;
    let mut inline_start: Option<usize> = None;
    loop {
        let event_start = usize::try_from(reader.buffer_position())
            .map_err(|_| "worksheet part is too large to address")?;
        let event = reader.read_event()?;
        match event {
            Event::Start(ref element) | Event::Empty(ref element) => {
                let self_closing = matches!(event, Event::Empty(_));
                match element.local_name().as_ref() {
                    b"sheetData" => in_sheet_data = true,
                    b"is" if in_sheet_data && !self_closing => inline_start = Some(event_start),
                    b"row" if in_sheet_data => {
                        let row_number = position.start_row(element)?;
                        let mut preserved: Vec<(String, String)> = Vec::new();
                        for attribute in element.attributes() {
                            let attribute = attribute?;
                            let key = attribute.key.as_ref();
                            let value = attribute_value(&attribute)?;
                            match key {
                                b"r" => {}
                                // spans is a load hint; stale spans after a
                                // rebuild are worse than none.
                                b"spans" => {}
                                _ => {
                                    preserved
                                        .push((String::from_utf8_lossy(key).into_owned(), value));
                                }
                            }
                        }
                        if !preserved.is_empty() {
                            row_attrs.insert(row_number as u32, preserved);
                        }
                        if self_closing {
                            position.end_row();
                        }
                    }
                    b"c" if in_sheet_data => {
                        let (reference, _) = position.cell_attributes(element)?;
                        let key = parse_cell_ref(&reference)
                            .map(|(col, row)| (col as u32, row as u32))
                            .ok_or_else(|| {
                                format!("worksheet cell '{reference}' has no position")
                            })?;
                        let mut style = None;
                        let mut cell_type = None;
                        current_cell_metadata = None;
                        for attribute in element.attributes() {
                            let attribute = attribute?;
                            match attribute.key.as_ref() {
                                b"s" => style = Some(attribute_value(&attribute)?),
                                b"t" => cell_type = Some(attribute_value(&attribute)?),
                                b"cm" => current_cell_metadata = Some(attribute_value(&attribute)?),
                                _ => {}
                            }
                        }
                        current_cell = Some(key);
                        cells.insert(
                            key,
                            OriginalCell {
                                style,
                                cell_type,
                                data_table_formula: None,
                                array_formula: None,
                                cached_value: String::new(),
                                retained_inline: None,
                                keeps_string_item: true,
                                keeps_style: true,
                            },
                        );
                    }
                    b"f" if in_sheet_data => {
                        let is_array = super::xlsx_import::is_array_formula(element)?;
                        if let (true, false, Some((col, row))) =
                            (is_array, self_closing, current_cell)
                        {
                            array_formula = Some(OriginalArrayFormula {
                                open_tag: format!(
                                    "<{}>",
                                    String::from_utf8_lossy(element.as_ref())
                                ),
                                text: String::new(),
                                cell: cell_reference(col, row),
                                cell_metadata: current_cell_metadata.clone(),
                            });
                        }
                        if super::xlsx_import::is_data_table_formula(element)? {
                            if let Some(cell) = current_cell
                                .as_ref()
                                .and_then(|reference| cells.get_mut(reference))
                            {
                                cell.data_table_formula = Some(
                                    format!("<{}/>", String::from_utf8_lossy(element.as_ref()))
                                        .into(),
                                );
                            }
                        }
                    }
                    b"v" if in_sheet_data => in_value = true,
                    _ => {}
                }
            }
            event @ (Event::Text(_) | Event::GeneralRef(_)) if array_formula.is_some() => {
                if let Some(formula) = array_formula.as_mut() {
                    formula.text.push_str(&crate::ooxml::event_text(&event)?);
                }
            }
            Event::End(element) if element.local_name().as_ref() == b"f" => {
                if let Some(cell) = current_cell
                    .as_ref()
                    .and_then(|reference| cells.get_mut(reference))
                {
                    cell.array_formula = array_formula.take().map(Box::new);
                }
            }
            event @ (Event::Text(_) | Event::GeneralRef(_)) if in_value => {
                if let Some(cell) = current_cell
                    .as_ref()
                    .and_then(|reference| cells.get_mut(reference))
                {
                    cell.cached_value
                        .push_str(&crate::ooxml::event_text(&event)?);
                }
            }
            Event::End(element) if element.local_name().as_ref() == b"v" => {
                in_value = false;
                // The import reads cached text decoded; compare like with like.
                if let Some(cell) = current_cell
                    .as_ref()
                    .and_then(|reference| cells.get_mut(reference))
                {
                    if cell.cached_value.contains("_x") {
                        cell.cached_value = unescape_xstring(&cell.cached_value).into_owned();
                    }
                }
            }
            Event::End(element) if element.local_name().as_ref() == b"is" => {
                let end = usize::try_from(reader.buffer_position())
                    .map_err(|_| "worksheet part is too large to address")?;
                let cell = current_cell
                    .as_ref()
                    .and_then(|reference| cells.get_mut(reference));
                if let (Some(cell), Some(start)) = (cell, inline_start.take()) {
                    let xml = &sheet_xml[start..end];
                    let rich = plain_si_text(xml)?.is_none();
                    if rich || xml.contains("_x") {
                        let (text, undecoded) = super::xlsx_import::string_item_texts(xml)?;
                        let undecoded = (undecoded != text).then_some(undecoded);
                        if rich || undecoded.is_some() {
                            cell.retained_inline = Some(Box::new(RetainedInline {
                                xml: xml.to_string(),
                                text,
                                undecoded,
                            }));
                        }
                    }
                }
            }
            Event::End(element) if element.local_name().as_ref() == b"c" => {
                current_cell = None;
                in_value = false;
                inline_start = None;
            }
            Event::End(element) if element.local_name().as_ref() == b"row" => position.end_row(),
            Event::End(element) if element.local_name().as_ref() == b"sheetData" => {
                in_sheet_data = false;
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(OriginalSheetData { cells, row_attrs })
}

/// The worksheet's `<sheetData>` element, under whichever prefix the part
/// binds SpreadsheetML to.
fn locate_sheet_data(sheet_xml: &str) -> SurgeryResult<qualified::Located> {
    Ok(qualified::root_child(sheet_xml, "sheetData")?
        .ok_or("worksheet part has no sheetData element")?)
}

/// Split a worksheet part around its `<sheetData>` element: everything
/// before the open tag and after the close tag is preserved verbatim.
fn split_sheet_data(sheet_xml: &str) -> SurgeryResult<(&str, &str)> {
    let sheet_data = locate_sheet_data(sheet_xml)?;
    Ok((
        &sheet_xml[..sheet_data.open.start],
        &sheet_xml[sheet_data.end()..],
    ))
}

/// (first (col, row), last (col, row)) spanned by the model's cells.
fn cells_extent(cells: &[ModelCell]) -> Option<((u32, u32), (u32, u32))> {
    cells.iter().fold(None, |extent, cell| {
        let ((first_col, first_row), (last_col, last_row)) =
            extent.unwrap_or(((cell.col, cell.row), (cell.col, cell.row)));
        Some((
            (first_col.min(cell.col), first_row.min(cell.row)),
            (last_col.max(cell.col), last_row.max(cell.row)),
        ))
    })
}

/// Grow a self-closing `<dimension ref="…"/>` so it covers `extent`:
/// openpyxl's read_only mode trusts the hint and drops columns past it.
/// Grow-only, so an element already covering the cells stays byte-identical;
/// any other shape (missing, non-self-closing, unparseable ref) is left alone.
fn grow_dimension_ref(before: String, extent: Option<((u32, u32), (u32, u32))>) -> String {
    let Some(((first_col, first_row), (last_col, last_row))) = extent else {
        return before;
    };
    // A part the reader cannot follow is left as it is, like any other
    // shape this does not grow.
    let Ok(Some(dimension)) = qualified::root_child(&before, "dimension") else {
        return before;
    };
    if dimension.close.is_some() {
        return before;
    }
    let tag_start = dimension.open.start;
    let tag = &before[dimension.open.clone()];
    let Some(ref_start) = tag.find(" ref=\"") else {
        return before;
    };
    let value_start = ref_start + " ref=\"".len();
    let Some(value_end) = tag[value_start..].find('"').map(|end| value_start + end) else {
        return before;
    };
    let Some(((col_a, row_a), (col_b, row_b))) = parse_a1_range(&tag[value_start..value_end])
    else {
        return before;
    };
    let declared = (
        col_a.min(col_b),
        row_a.min(row_b),
        col_a.max(col_b),
        row_a.max(row_b),
    );
    let covered = (
        declared.0.min(first_col as usize),
        declared.1.min(first_row as usize),
        declared.2.max(last_col as usize),
        declared.3.max(last_row as usize),
    );
    if covered == declared {
        return before;
    }
    let (min_col, min_row, max_col, max_row) = covered;
    format!(
        "{}{}{min_row}:{}{max_row}{}",
        &before[..tag_start + value_start],
        column_label_one_based(min_col),
        column_label_one_based(max_col),
        &before[tag_start + value_end..]
    )
}

/// Canonical A1 reference for a 1-based (col, row).
fn cell_reference(col: u32, row: u32) -> String {
    format!("{}{row}", column_label_one_based(col as usize))
}

/// The original package cell behind a CURRENT model position, resolved
/// through the inverse maps; `None` when the position was created by an
/// insertion.
fn original_cell_for<'a>(
    original: &'a OriginalSheetData,
    maps: &SheetMaps,
    row: u32,
    col: u32,
) -> Option<&'a OriginalCell> {
    let original_row = maps.rows.inverse(i64::from(row))?;
    let original_col = maps.cols.inverse(i64::from(col))?;
    original
        .cells
        .get(&(original_col as u32, original_row as u32))
}

/// The cellXf index the original package assigned a cell (its `s=`
/// attribute), `None` when absent or malformed. Feeds `StyledXfKey` so the
/// key derived at collection time and at serialization time agree.
fn original_xf_index(original: &OriginalCell) -> Option<u32> {
    original.style.as_deref()?.parse().ok()
}

/// The style index a cell keeps as the package wrote it: the cell's own,
/// while no batch wrote or restyled the cell.
fn kept_style(original: Option<&OriginalCell>) -> Option<&str> {
    original
        .filter(|original| original.keeps_style)
        .and_then(|original| original.style.as_deref())
}

fn rebuild_sheet_xml(
    original_xml: &str,
    remapped_tail: Option<&str>,
    original: &OriginalSheetData,
    sheet: &ModelSheet,
    maps: &SheetMaps,
    style_plan: &StylePlan,
    shared_strings: &mut SharedStrings,
) -> SurgeryResult<String> {
    let located = locate_sheet_data(original_xml)?;
    let (before, after) = (
        &original_xml[..located.open.start],
        &original_xml[located.end()..],
    );
    // Preserve the remapped tail while retaining dimension-growth fixes.
    let after = remapped_tail.unwrap_or(after);
    // Column mapping and model widths patch <cols>, and cells past the
    // <dimension> grow it; with none of these, the pre-sheetData segment
    // stays byte-identical (verbatim <cols> included).
    let before = patch_cols_xml(before, &maps.cols, &sheet.widths)?;
    let before = grow_dimension_ref(before, cells_extent(&sheet.cells));
    shared_strings.original_references += original
        .cells
        .values()
        .filter(|cell| cell.cell_type.as_deref() == Some("s"))
        .count();
    // The new rows carry the prefix of the element they go into, and that
    // element keeps its own tags: a namespace it declares itself (and
    // nothing above it does) still binds them.
    let built = build_sheet_rows(sheet, original, maps, style_plan, shared_strings);
    let rows = qualified::qualify(&built.xml, &located.prefix)?;
    let sheet_data = if rows.is_empty() && located.close.is_none() {
        original_xml[located.open.clone()].to_string()
    } else {
        qualified::with_content(original_xml, &located, "sheetData", &rows)
    };
    let rebuilt = format!("{before}{sheet_data}{after}");
    // A retained row attribute may be a namespace declaration, and one that
    // rebinds the prefix the rows are written with would move them, and
    // their cells, out of the worksheet's namespace: still XML, no longer
    // cells. Count them by expanded name before the part is used.
    let declares = |name: &str| name == "xmlns" || name.starts_with("xmlns:");
    if original
        .row_attrs
        .values()
        .flatten()
        .any(|(name, _)| declares(name))
        && (qualified::count(&rebuilt, "row", 2)? != built.rows
            || qualified::count(&rebuilt, "c", 3)? != built.cells)
    {
        return Err(
            "a row's namespace declaration would move its cells out of the worksheet's namespace"
                .into(),
        );
    }
    Ok(rebuilt)
}

/// What [`build_sheet_rows`] wrote.
struct SheetRows {
    /// The `<row>` elements, with unprefixed names.
    xml: String,
    rows: usize,
    cells: usize,
}

/// Serialize the model's cells into `<sheetData>`, resolving original
/// styles/types through the structural maps and merging remapped original
/// row attributes with model row heights.
fn build_sheet_data(
    sheet: &ModelSheet,
    original: &OriginalSheetData,
    maps: &SheetMaps,
    style_plan: &StylePlan,
    shared_strings: &mut SharedStrings,
) -> String {
    let rows = build_sheet_rows(sheet, original, maps, style_plan, shared_strings);
    format!("<sheetData>{}</sheetData>", rows.xml)
}

/// The rows of [`build_sheet_data`], without the element that holds them.
fn build_sheet_rows(
    sheet: &ModelSheet,
    original: &OriginalSheetData,
    maps: &SheetMaps,
    style_plan: &StylePlan,
    shared_strings: &mut SharedStrings,
) -> SheetRows {
    // row -> col -> serialized cell (current coordinates).
    let mut rows: BTreeMap<u32, BTreeMap<u32, String>> = BTreeMap::new();
    let mut covered: HashSet<(u32, u32)> = HashSet::with_capacity(sheet.cells.len());
    for cell in &sheet.cells {
        covered.insert((cell.row, cell.col));
        rows.entry(cell.row).or_default().insert(
            cell.col,
            serialize_cell(
                cell,
                original_cell_for(original, maps, cell.row, cell.col),
                sheet.array_ranges.get(&cell.cell_ref).map(String::as_str),
                style_plan,
                shared_strings,
            ),
        );
    }
    // Styled original cells the model no longer holds keep their style as
    // empty cells — Excel's own "delete contents" behavior — emitted at
    // their CURRENT position; cells whose band was deleted drop with it.
    for (&(original_col, original_row), meta) in &original.cells {
        let Some(style) = meta.style.as_deref() else {
            continue;
        };
        let (Some(row), Some(col)) = (
            maps.rows.forward(original_row as i64),
            maps.cols.forward(original_col as i64),
        ) else {
            continue;
        };
        let (row, col) = (row as u32, col as u32);
        if covered.contains(&(row, col)) {
            continue;
        }
        rows.entry(row)
            .or_default()
            .entry(col)
            .or_insert_with(|| format!("<c r=\"{}\" s=\"{style}\"/>", cell_reference(col, row)));
    }

    // Original row attributes (custom height, hidden, outline) move to the
    // row's current position; model row heights OVERRIDE the original
    // ht/customHeight pair — merged, never duplicated.
    let mut row_attrs: BTreeMap<u32, Vec<(String, String)>> = BTreeMap::new();
    for (original_row, attrs) in &original.row_attrs {
        if let Some(row) = maps.rows.forward(*original_row as i64) {
            row_attrs.insert(row as u32, attrs.clone());
        }
    }
    for (&row, &height_px) in &sheet.heights {
        let attrs = row_attrs.entry(row).or_default();
        attrs.retain(|(name, _)| name != "ht" && name != "customHeight");
        attrs.push((
            "ht".to_string(),
            excel_row_height_from_px(height_px).to_string(),
        ));
        attrs.push(("customHeight".to_string(), "1".to_string()));
    }
    // Rows carrying attributes but no surviving cells must keep their <row>
    // element — dropping it would silently reset heights and visibility.
    for (row, attrs) in &row_attrs {
        if !attrs.is_empty() {
            rows.entry(*row).or_default();
        }
    }

    let mut sheet_data = String::new();
    for (row_number, cells) in &rows {
        let attrs = row_attrs
            .get(row_number)
            .map(|attrs| serialize_attributes(attrs))
            .unwrap_or_default();
        sheet_data.push_str(&format!("<row r=\"{row_number}\"{attrs}>"));
        for cell_xml in cells.values() {
            sheet_data.push_str(cell_xml);
        }
        sheet_data.push_str("</row>");
    }
    SheetRows {
        xml: sheet_data,
        rows: rows.len(),
        cells: rows.values().map(BTreeMap::len).sum(),
    }
}

/// A fresh worksheet part for a sheet added since import, generated purely
/// from model state (there is no original part to patch).
fn build_worksheet_part(
    sheet: &ModelSheet,
    style_plan: &StylePlan,
    shared_strings: &mut SharedStrings,
) -> SurgeryResult<String> {
    let cols = patch_cols_xml("", &AxisMap::identity(), &sheet.widths)?;
    let sheet_data = build_sheet_data(
        sheet,
        &OriginalSheetData::default(),
        &SheetMaps::identity(),
        style_plan,
        shared_strings,
    );
    Ok(format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <worksheet xmlns=\"{SPREADSHEET_MAIN_XMLNS}\" xmlns:r=\"{RELATIONSHIPS_XMLNS}\">\
         {cols}{sheet_data}</worksheet>"
    ))
}

// ── Column widths (<cols>) and row heights ─────────────────────────

/// Excel's `<col width>` attribute counts default-font digit widths:
/// `px = round(width * 7) + 5` for the Calibri-11 default (maxDigitWidth 7).
/// Inverting that maps the model's engine pixels to the attribute value —
/// an approximation for non-default workbook fonts, rounded to 4 decimals.
fn excel_width_from_px(px: f64) -> f64 {
    (((px - 5.0).max(0.0) / 7.0) * 10_000.0).round() / 10_000.0
}

/// Excel's `<row ht>` attribute is in points; the engine's row heights are
/// pixels at the IronCalc factor of 2 px per point (its import reads
/// `ht * 2`, so `px / 2` closes the round trip). Rounded to 4 decimals.
fn excel_row_height_from_px(px: f64) -> f64 {
    (crate::sheet_core::row_height_to_points(px) * 10_000.0).round() / 10_000.0
}

/// One `<col>` range, with every attribute other than min/max preserved
/// verbatim (style, hidden, bestFit, ...).
struct ColRange {
    min: u32,
    max: u32,
    /// (name, value) pairs excluding min/max, in document order.
    attrs: Vec<(String, String)>,
}

fn serialize_col_range(range: &ColRange) -> String {
    format!(
        "<col min=\"{}\" max=\"{}\"{}/>",
        range.min,
        range.max,
        serialize_attributes(&range.attrs)
    )
}

fn parse_cols_block(cols_xml: &str) -> SurgeryResult<Vec<ColRange>> {
    let mut reader = Reader::from_str(cols_xml);
    let mut ranges = Vec::new();
    loop {
        match reader.read_event()? {
            Event::Start(element) | Event::Empty(element)
                if element.local_name().as_ref() == b"col" =>
            {
                let mut min = None;
                let mut max = None;
                let mut attrs = Vec::new();
                for attribute in element.attributes() {
                    let attribute = attribute?;
                    let value = attribute_value(&attribute)?;
                    match attribute.key.as_ref() {
                        b"min" => min = value.parse::<u32>().ok(),
                        b"max" => max = value.parse::<u32>().ok(),
                        key => {
                            attrs.push((String::from_utf8_lossy(key).into_owned(), value));
                        }
                    }
                }
                let (Some(min), Some(max)) = (min, max) else {
                    return Err("worksheet col element lacks min or max".into());
                };
                ranges.push(ColRange { min, max, attrs });
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(ranges)
}

/// Remap the package's `<col>` ranges through the column map (splitting
/// where insertions landed inside a range, dropping deleted columns) and
/// overlay the model's custom widths. With an identity map and no widths
/// the segment is returned untouched (byte-identical). Each overridden
/// column becomes its own single-column `<col>` (width from the model,
/// customWidth="1", every other original attribute kept); untouched ranges
/// survive verbatim apart from remapped min/max. A sheet without a `<cols>`
/// element gets one inserted directly before `<sheetData>` (its schema
/// slot); a sheet whose every ranged column was deleted loses the element
/// (an empty `<cols>` is schema-invalid).
fn patch_cols_xml(
    before: &str,
    col_map: &AxisMap,
    widths: &BTreeMap<u32, f64>,
) -> SurgeryResult<String> {
    if widths.is_empty() && col_map.is_identity() {
        return Ok(before.to_string());
    }

    // The collection is the worksheet's own `<cols>` child, under whichever
    // prefix the part binds SpreadsheetML to; the rewritten one keeps it.
    let located = qualified::root_child(before, "cols")?;
    let (prefix, ranges, suffix, qualifier) = match &located {
        Some(cols) => {
            let (start, end) = (cols.open.start, cols.end());
            let ranges = match cols.close {
                Some(_) => parse_cols_block(&before[start..end])?,
                // Degenerate self-closing <cols/>: treat as absent.
                None => Vec::new(),
            };
            (
                before[..start].to_string(),
                ranges,
                before[end..].to_string(),
                cols.prefix.clone(),
            )
        }
        // No cols element: insert one at the end of the pre-sheetData
        // segment, i.e. immediately before <sheetData>, spelled as the
        // worksheet element is.
        None => (
            before.to_string(),
            Vec::new(),
            String::new(),
            qualified::root(before, "worksheet")?
                .map(|worksheet| worksheet.prefix)
                .unwrap_or_default(),
        ),
    };

    // Original ranges into current column space.
    let mut remapped: Vec<ColRange> = Vec::new();
    for range in &ranges {
        for (min, max) in col_map.map_range(i64::from(range.min), i64::from(range.max)) {
            remapped.push(ColRange {
                min: min as u32,
                max: max as u32,
                attrs: range.attrs.clone(),
            });
        }
    }
    // Imported dimensions are a rounded pixel projection. Preserve their
    // original OOXML attributes unless the modeled width actually changed;
    // inverting the rounded value otherwise drifts on an unrelated cell edit.
    let mut overrides = BTreeMap::new();
    for (&col, &px) in widths {
        let original = remapped
            .iter()
            .find(|range| range.min <= col && col <= range.max)
            .and_then(|range| range.attrs.iter().find(|(name, _)| name == "width"))
            .and_then(|(_, value)| value.parse::<f64>().ok())
            .filter(|width| width.is_finite() && *width > 0.0);
        let unchanged = original.is_some_and(|width| {
            (f64::from(super::xlsx_import::column_width_pixels(width)) - px).abs() < f64::EPSILON
        });
        if !unchanged {
            overrides.insert(col, px);
        }
    }
    let widths = &overrides;
    // A non-identity map that never touched these ranges keeps the segment
    // byte-identical.
    if widths.is_empty()
        && remapped.len() == ranges.len()
        && remapped
            .iter()
            .zip(&ranges)
            .all(|(mapped, original)| mapped.min == original.min && mapped.max == original.max)
    {
        return Ok(before.to_string());
    }

    // Split remapped ranges around the overridden columns, keeping their
    // attributes; the overridden columns keep the covering range's
    // attributes too (style, hidden, ...) minus width/customWidth.
    let mut result: Vec<ColRange> = Vec::new();
    for range in &remapped {
        let mut cursor = range.min;
        for (&col, _) in widths.range(range.min..=range.max) {
            if col > cursor {
                result.push(ColRange {
                    min: cursor,
                    max: col - 1,
                    attrs: range.attrs.clone(),
                });
            }
            cursor = col + 1;
        }
        if cursor <= range.max {
            result.push(ColRange {
                min: cursor,
                max: range.max,
                attrs: range.attrs.clone(),
            });
        }
    }
    for (&col, &px) in widths {
        let base = remapped
            .iter()
            .find(|range| range.min <= col && col <= range.max);
        let mut attrs: Vec<(String, String)> = base
            .map(|range| {
                range
                    .attrs
                    .iter()
                    .filter(|(name, _)| name != "width" && name != "customWidth")
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        attrs.push(("width".to_string(), excel_width_from_px(px).to_string()));
        attrs.push(("customWidth".to_string(), "1".to_string()));
        result.push(ColRange {
            min: col,
            max: col,
            attrs,
        });
    }
    result.sort_by_key(|range| range.min);

    if result.is_empty() {
        return Ok(format!("{prefix}{suffix}"));
    }
    let ranges_xml: String = result.iter().map(serialize_col_range).collect();
    let cols_xml = match &located {
        // The collection keeps its own tags, and with them any namespace it
        // declares for what it holds.
        Some(cols) => {
            let ranges_xml = qualified::qualify(&ranges_xml, &qualifier)?;
            qualified::with_content(before, cols, "cols", &ranges_xml)
        }
        None => qualified::qualify(&format!("<cols>{ranges_xml}</cols>"), &qualifier)?.into_owned(),
    };
    Ok(format!("{prefix}{cols_xml}{suffix}"))
}

/// The style attribute of a cell the ledger wrote or restyled, or one the
/// package never held. Model-applied styles win (a composed xf carrying the
/// model number format too, when set, and inheriting the original xf's
/// remaining aspects); then model-set number formats; otherwise the cell
/// keeps whatever style the original package assigned it.
fn model_style_attr(
    cell: &ModelCell,
    original: Option<&OriginalCell>,
    style_plan: &StylePlan,
) -> String {
    let style_index = match cell.style_choice(
        original.and_then(original_xf_index),
        &style_plan.imported_xfs,
    ) {
        StyleChoice::Composed(key) => style_plan.style_for_styled.get(&key).map(u32::to_string),
        StyleChoice::Format(code) => style_plan.style_for_format.get(&code).map(u32::to_string),
        StyleChoice::Original => original.and_then(|meta| meta.style.clone()),
    };
    style_index
        .map(|index| format!(" s=\"{index}\""))
        .unwrap_or_default()
}

/// `fills` is the range the cell's formula fills, when it fills more than
/// its own cell.
fn serialize_cell(
    cell: &ModelCell,
    original: Option<&OriginalCell>,
    fills: Option<&str>,
    style_plan: &StylePlan,
    shared_strings: &mut SharedStrings,
) -> String {
    let style_attr = if let Some(style) = kept_style(original) {
        format!(" s=\"{style}\"")
    } else {
        model_style_attr(cell, original, style_plan)
    };
    let reference = &cell.cell_ref;

    if cell.formula.is_none() {
        if let Some(original) = original {
            if let Some(formula) = &original.data_table_formula {
                let same_cache = match &cell.value_json {
                    Some(Value::Number(number)) => {
                        number.as_f64() == original.cached_value.parse::<f64>().ok()
                    }
                    Some(Value::String(text)) => text == &original.cached_value,
                    _ => false,
                };
                if same_cache {
                    let kind = original
                        .cell_type
                        .as_ref()
                        .map(|kind| format!(" t=\"{}\"", escape_xml(kind)))
                        .unwrap_or_default();
                    return format!(
                        "<c r=\"{reference}\"{style_attr}{kind}>{formula}<v>{}</v></c>",
                        escape_xstring(&original.cached_value)
                    );
                }
            }
        }
    }

    if let Some(formula) = cell.formula.as_deref() {
        // Engine parse failures export as the literal formula text: Excel
        // cannot parse them either and would repair the cell down to 0.
        if cell.value_type.as_deref() == Some("e") && cell.display == ENGINE_PARSE_FAILURE {
            let text = formula.trim();
            return shared_strings.string_cell(reference, &style_attr, text);
        }
        let body = escape_formula_text(formula.trim().trim_start_matches('='));
        let (type_attr, cached) = formula_cached_value(cell, original);
        let kept = original
            .and_then(|original| original.array_formula.as_ref())
            .and_then(|array| array.unchanged_at(reference, formula.trim()));
        let open_tag = formula_open_tag(kept.map(|array| array.open_tag.as_str()), fills);
        let cell_metadata = kept
            .and_then(|array| array.cell_metadata.as_deref())
            .map(|index| format!(" cm=\"{}\"", escape_xml(index)))
            .unwrap_or_default();
        return format!(
            "<c r=\"{reference}\"{style_attr}{type_attr}{cell_metadata}>{open_tag}{body}</f>{cached}</c>"
        );
    }

    match &cell.value_json {
        Some(Value::Number(number)) => {
            format!("<c r=\"{reference}\"{style_attr}><v>{number}</v></c>")
        }
        Some(Value::Bool(boolean)) => format!(
            "<c r=\"{reference}\"{style_attr} t=\"b\"><v>{}</v></c>",
            u8::from(*boolean)
        ),
        Some(Value::String(text)) => {
            // Retained/engine kind distinguishes error constants from literal
            // error-looking text, even when their JSON values are identical.
            if cell.value_type.as_deref() == Some("e")
                || (cell.value_type.is_none()
                    && original.is_some_and(|meta| {
                        meta.cell_type.as_deref() == Some("e") && meta.cached_value == *text
                    }))
            {
                format!(
                    "<c r=\"{reference}\"{style_attr} t=\"e\"><v>{}</v></c>",
                    escape_xstring(text)
                )
            } else if let Some(cell) =
                shared_strings.retained_string_cell(reference, &style_attr, text, original)
            {
                cell
            } else {
                shared_strings.string_cell(reference, &style_attr, text)
            }
        }
        _ if !cell.display.is_empty() => text_value_cell(
            reference,
            &style_attr,
            &cell.display,
            cell.value_type.as_deref(),
            original,
            shared_strings,
        ),
        // Format-only cell: keep the style, no value.
        _ => format!("<c r=\"{reference}\"{style_attr}/>"),
    }
}

/// Legacy display-only fallback (no typed value). Plain numerals stay numeric,
/// retained error kinds stay errors, and source boolean text stays boolean.
/// Unknown display strings never establish an error kind.
fn text_value_cell(
    reference: &str,
    style_attr: &str,
    text: &str,
    value_type: Option<&str>,
    original: Option<&OriginalCell>,
    shared_strings: &mut SharedStrings,
) -> String {
    if is_plain_number(text) {
        return format!(
            "<c r=\"{reference}\"{style_attr}><v>{}</v></c>",
            text.trim()
        );
    }
    let kind = value_type.or_else(|| {
        original
            .filter(|meta| meta.cached_value == text)
            .and_then(|meta| meta.cell_type.as_deref())
    });
    if kind == Some("e") && crate::calc::is_excel_error_literal(text) {
        return format!(
            "<c r=\"{reference}\"{style_attr} t=\"e\"><v>{}</v></c>",
            escape_xstring(text)
        );
    }
    let was_boolean = original
        .and_then(|meta| meta.cell_type.as_deref())
        .is_some_and(|cell_type| cell_type == "b");
    if was_boolean && text.eq_ignore_ascii_case("true") {
        return format!("<c r=\"{reference}\"{style_attr} t=\"b\"><v>1</v></c>");
    }
    if was_boolean && text.eq_ignore_ascii_case("false") {
        return format!("<c r=\"{reference}\"{style_attr} t=\"b\"><v>0</v></c>");
    }
    shared_strings.string_cell(reference, style_attr, text)
}

/// Cached-result attributes for a formula cell: (type attribute, `<v>`).
fn formula_cached_value(cell: &ModelCell, original: Option<&OriginalCell>) -> (String, String) {
    let retained_kind = |text: &str| {
        cell.value_type.as_deref().or_else(|| {
            original
                .filter(|meta| meta.cached_value == text)
                .and_then(|meta| meta.cell_type.as_deref())
        })
    };
    let from_text = |text: &str| -> (String, String) {
        if text.is_empty() {
            (String::new(), String::new())
        } else if is_plain_number(text) {
            (String::new(), format!("<v>{}</v>", text.trim()))
        } else if retained_kind(text) == Some("e") && crate::calc::is_excel_error_literal(text) {
            (
                " t=\"e\"".to_string(),
                format!("<v>{}</v>", escape_xstring(text)),
            )
        } else {
            (
                " t=\"str\"".to_string(),
                format!("<v>{}</v>", escape_xstring(text)),
            )
        }
    };
    match &cell.value_json {
        Some(Value::Number(number)) => (String::new(), format!("<v>{number}</v>")),
        Some(Value::Bool(boolean)) => (
            " t=\"b\"".to_string(),
            format!("<v>{}</v>", u8::from(*boolean)),
        ),
        // A typed string cache is already calculation/import truth. Do not
        // guess its type from its spelling: ="00123" must stay text and =""
        // must carry a valid empty string cache rather than losing <v>.
        Some(Value::String(text)) if retained_kind(text) != Some("e") => (
            " t=\"str\"".to_string(),
            format!("<v>{}</v>", escape_xstring(text)),
        ),
        Some(Value::String(text)) => from_text(text),
        _ => from_text(&cell.display),
    }
}

// ── Shared strings ─────────────────────────────────────────────────

struct SharedStrings {
    /// True when the package has an xl/sharedStrings.xml to rebuild.
    /// Otherwise cells use inline strings, so no new part gets wired into
    /// content types and relationships.
    enabled: bool,
    /// Plain text -> index into `ordered` (rich-text entries are never
    /// reusable and have no key here).
    indices: HashMap<String, usize>,
    /// Serialized `<si>` elements, in table order.
    ordered: Vec<String>,
    /// The text the import read from each original rich-text entry, by
    /// index: only the cells that pointed at one may point at it again.
    rich_texts: HashMap<usize, String>,
    /// The undecoded text of each original entry holding `_xHHHH_`
    /// escapes, by index: what an import before 2026-10 stored, so an
    /// older model's untouched cell still finds its entry.
    undecoded_texts: HashMap<usize, String>,
    references: usize,
    /// String cells the modeled sheets held in the original package: with
    /// `references`, how far the part's `count` moves.
    original_references: usize,
    /// The original part and where it is patched; `None` when no part was
    /// seeded.
    source: Option<SharedStringsSource>,
    /// What the original part writes before a SpreadsheetML name: `x:`, or
    /// nothing where the namespace is the default. The rebuilt part and its
    /// new items are spelled the same way, so the retained items still bind.
    prefix: String,
}

impl SharedStrings {
    fn new(enabled: bool) -> Self {
        Self {
            enabled,
            indices: HashMap::new(),
            ordered: Vec::new(),
            rich_texts: HashMap::new(),
            undecoded_texts: HashMap::new(),
            references: 0,
            original_references: 0,
            source: None,
            prefix: String::new(),
        }
    }

    /// Seed the table with the original part's `<si>` entries, verbatim and
    /// in order — the stable-append anchor: every original entry keeps its
    /// index, so ghost worksheet parts keep valid `t="s"` indices and
    /// modeled sheets never renumber each other. Plain single-`<t>` entries
    /// are reusable by modeled cells; rich-text runs hold their slot but
    /// never match.
    fn seed_from_original(&mut self, sst_xml: &str) -> SurgeryResult<()> {
        // The items are the root's own `<si>` children, under whichever
        // prefix the part binds SpreadsheetML to.
        let root =
            qualified::root(sst_xml, "sst")?.ok_or("sharedStrings.xml has no sst element")?;
        self.prefix = root.prefix;
        // New items follow the last one, ahead of anything else the table
        // holds (an extension list).
        let mut append_at = root.open.end;
        for item in qualified::root_children(sst_xml, "si")? {
            append_at = item.end();
            let (start, element_end) = (item.open.start, item.end());
            let element = &sst_xml[start..element_end];
            let index = self.ordered.len();
            match plain_si_text(element)? {
                Some(text) => {
                    self.indices.entry(text).or_insert(index);
                }
                None => {
                    let (text, _) = super::xlsx_import::string_item_texts(element)?;
                    self.rich_texts.insert(index, text);
                }
            }
            if element.contains("_x") {
                let (decoded, undecoded) = super::xlsx_import::string_item_texts(element)?;
                if decoded != undecoded {
                    self.undecoded_texts.insert(index, undecoded);
                }
            }
            self.ordered.push(element.to_string());
        }
        self.source = Some(SharedStringsSource {
            xml: sst_xml.to_string(),
            root_open: root.open,
            append_at,
            items: self.ordered.len(),
        });
        Ok(())
    }

    /// The cell as it was written, when the ledger never wrote it and the
    /// model still holds what an import read from its string item: a rich
    /// item (shared or inline), or an item with escapes an older import
    /// left undecoded. A plain item is found by its text in `string_cell`.
    fn retained_string_cell(
        &mut self,
        reference: &str,
        style_attr: &str,
        text: &str,
        original: Option<&OriginalCell>,
    ) -> Option<String> {
        let original = original.filter(|original| original.keeps_string_item)?;
        match original.cell_type.as_deref() {
            Some("s") if self.enabled => {
                let index = original.cached_value.trim().parse::<usize>().ok()?;
                let reads = |texts: &HashMap<usize, String>| {
                    texts.get(&index).map(String::as_str) == Some(text)
                };
                if !reads(&self.rich_texts) && !reads(&self.undecoded_texts) {
                    return None;
                }
                self.references += 1;
                Some(format!(
                    "<c r=\"{reference}\"{style_attr} t=\"s\"><v>{index}</v></c>"
                ))
            }
            Some("inlineStr") => {
                let inline = original.retained_inline.as_ref()?;
                (inline.text == text || inline.undecoded.as_deref() == Some(text)).then(|| {
                    format!(
                        "<c r=\"{reference}\"{style_attr} t=\"inlineStr\">{}</c>",
                        inline.xml
                    )
                })
            }
            _ => None,
        }
    }

    fn string_cell(&mut self, reference: &str, style_attr: &str, text: &str) -> String {
        if self.enabled {
            self.references += 1;
            let index = match self.indices.get(text) {
                Some(&index) => index,
                None => {
                    let index = self.ordered.len();
                    self.indices.insert(text.to_string(), index);
                    let prefix = &self.prefix;
                    self.ordered.push(format!(
                        "<{prefix}si>{}</{prefix}si>",
                        t_element_named(&format!("{prefix}t"), text)
                    ));
                    index
                }
            };
            format!("<c r=\"{reference}\"{style_attr} t=\"s\"><v>{index}</v></c>")
        } else {
            format!(
                "<c r=\"{reference}\"{style_attr} t=\"inlineStr\"><is>{}</is></c>",
                t_element(text)
            )
        }
    }

    /// The part to write, or `None` to leave the original as it is: an
    /// export that adds no string does not touch it. One that does splices
    /// the new items into the original text, so every existing item, the
    /// root's namespace declarations and anything else the table holds
    /// stay as written.
    fn updated_xml(&self) -> Option<String> {
        let Some(source) = &self.source else {
            return self.enabled.then(|| self.to_xml());
        };
        let added = &self.ordered[source.items..];
        if added.is_empty() {
            return None;
        }
        let xml = &source.xml;
        let tag = &xml[source.root_open.clone()];
        // `count` moves by the modeled references gained or lost (the
        // sheets not modeled keep theirs); `uniqueCount` by the items added.
        let tag = shift_count(tag, " count=\"", |count| {
            (count + self.references).saturating_sub(self.original_references)
        });
        let tag = shift_count(&tag, " uniqueCount=\"", |count| count + added.len());
        let prefix = &self.prefix;
        Some(match tag.strip_suffix("/>") {
            // `<sst …/>`: opened to take the items.
            Some(open) => format!(
                "{}{open}>{}</{prefix}sst>{}",
                &xml[..source.root_open.start],
                added.concat(),
                &xml[source.root_open.end..]
            ),
            None => format!(
                "{}{tag}{}{}{}",
                &xml[..source.root_open.start],
                &xml[source.root_open.end..source.append_at],
                added.concat(),
                &xml[source.append_at..]
            ),
        })
    }

    /// A table written from nothing, for a table no part seeded.
    fn to_xml(&self) -> String {
        // `count` tallies modeled references only; both attributes are load
        // hints, not bindings.
        let mut xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><sst xmlns="{SPREADSHEET_MAIN_XMLNS}" count="{}" uniqueCount="{}">"#,
            self.references,
            self.ordered.len()
        );
        for element in &self.ordered {
            xml.push_str(element);
        }
        xml.push_str("</sst>");
        xml
    }
}

/// The shared-strings part an export started from.
struct SharedStringsSource {
    xml: String,
    /// The `<sst>` start tag.
    root_open: std::ops::Range<usize>,
    /// Just past the last original item.
    append_at: usize,
    /// How many items it holds.
    items: usize,
}

/// `tag` with the number after `marker` (` count="`) replaced by what
/// `shift` makes of it; unchanged when the tag has no such attribute or it
/// holds no number.
fn shift_count(tag: &str, marker: &str, shift: impl Fn(usize) -> usize) -> String {
    let value = tag.find(marker).and_then(|at| {
        let start = at + marker.len();
        let end = start + tag[start..].find('"')?;
        Some((start..end, tag[start..end].parse::<usize>().ok()?))
    });
    match value {
        Some((range, count)) => format!(
            "{}{}{}",
            &tag[..range.start],
            shift(count),
            &tag[range.end..]
        ),
        None => tag.to_string(),
    }
}

/// The plain text of a string item (`<si>`, or a cell's inline `<is>`)
/// holding exactly one `<t>` child, decoded; `None` for rich-text (`<r>`)
/// or phonetic entries.
fn plain_si_text(si_xml: &str) -> SurgeryResult<Option<String>> {
    let mut reader = Reader::from_str(si_xml);
    let mut seen_t = false;
    let mut in_t = false;
    let mut text = String::new();
    loop {
        match reader.read_event()? {
            Event::Start(element) => match element.local_name().as_ref() {
                b"si" | b"is" => {}
                b"t" if !seen_t => {
                    seen_t = true;
                    in_t = true;
                }
                _ => return Ok(None),
            },
            Event::Empty(element) => match element.local_name().as_ref() {
                b"si" | b"is" => {}
                b"t" if !seen_t => seen_t = true,
                _ => return Ok(None),
            },
            Event::End(element) if element.local_name().as_ref() == b"t" => in_t = false,
            event @ (Event::Text(_) | Event::GeneralRef(_)) if in_t => {
                text.push_str(&crate::ooxml::event_text(&event)?)
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(seen_t.then(|| unescape_xstring(&text).into_owned()))
}

/// A string item's `<t>`, with Excel's ST_Xstring escapes (see
/// `ooxml::escape_xstring`): text with a control character or a carriage
/// return stays XML and reads back exactly.
fn t_element(text: &str) -> String {
    t_element_named("t", text)
}

/// [`t_element`] under the name a part gives `<t>`: `x:t` where the part
/// binds SpreadsheetML to the prefix `x`.
fn t_element_named(name: &str, text: &str) -> String {
    let escaped = escape_xstring(text);
    let needs_preserve = text
        .chars()
        .next()
        .zip(text.chars().last())
        .is_some_and(|(first, last)| first.is_whitespace() || last.is_whitespace());
    if needs_preserve {
        format!("<{name} xml:space=\"preserve\">{escaped}</{name}>")
    } else {
        format!("<{name}>{escaped}</{name}>")
    }
}

/// A formula's `<f>` text. Only characters XML 1.0 forbids (a raw control
/// character typed into a string literal) become `_xHHHH_`, so the part
/// stays XML; escape-shaped text is written as is, because LibreOffice
/// reads `<f>` literally and the import never decodes it.
fn escape_formula_text(formula: &str) -> String {
    if formula.chars().all(crate::ooxml::is_xml_char) {
        return escape_xml(formula);
    }
    let encoded: String = formula
        .chars()
        .map(|character| {
            if crate::ooxml::is_xml_char(character) {
                character.to_string()
            } else {
                format!("_x{:04X}_", u32::from(character))
            }
        })
        .collect();
    escape_xml(&encoded)
}

// ── Styles (append-only) ───────────────────────────────────────────

struct StylePlan {
    /// Model number-format code -> cellXf index to use in `s=`, for cells
    /// carrying ONLY a number format.
    style_for_format: HashMap<String, u32>,
    /// Composed style tuple -> cellXf index, for cells carrying model style
    /// aspects (one xf per distinct combination; a styled cell with a
    /// number format gets ONE xf holding both).
    style_for_styled: HashMap<StyledXfKey, u32>,
    /// Rewritten styles part; `None` when nothing needed appending, which
    /// keeps the original part byte-identical.
    updated_styles_xml: Option<String>,
    /// What the import read from each original cellXf (see
    /// `ModelCell::style_choice`); the export sets it after planning.
    imported_xfs: Vec<ImportedCellXf>,
}

/// One appended composed cellXf: the (original xf, number format, font
/// color, font emphasis, fill, borders, alignment) tuple a styled model cell needs.
/// Colors are `#RRGGBB`. `original_xf` is the index of the cellXf the
/// ORIGINAL package assigned the cell (`None` for cells the package never
/// styled): the composed xf inherits its number format, border, fill,
/// font, and alignment aspects wherever the model does not override them —
/// model borders REPLACE the whole original border element (per-edge state
/// is model-canonical), model alignment axes merge over the original
/// `<alignment>` attributes.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct StyledXfKey {
    original_xf: Option<u32>,
    number_format: Option<String>,
    font_color: Option<String>,
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<bool>,
    fill_color: Option<String>,
    borders: Option<SpreadsheetBorders>,
    align_h: Option<String>,
    align_v: Option<String>,
}

/// The model-controlled font aspects layered over one original workbook
/// font. `None` means preserve the corresponding aspect from `base_font`;
/// `Some(false)` explicitly clears it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ComposedFontKey {
    base_font: Option<u32>,
    color: Option<String>,
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<bool>,
}

/// Custom number formats start here; below are the ECMA-376 builtins.
const FIRST_CUSTOM_NUMFMT_ID: u32 = 164;

fn builtin_numfmt_id(code: &str) -> Option<u32> {
    let id = match code {
        "General" => 0,
        "0" => 1,
        "0.00" => 2,
        "#,##0" => 3,
        "#,##0.00" => 4,
        "0%" => 9,
        "0.00%" => 10,
        "0.00E+00" => 11,
        "# ?/?" => 12,
        "# ??/??" => 13,
        "mm-dd-yy" => 14,
        "d-mmm-yy" => 15,
        "d-mmm" => 16,
        "mmm-yy" => 17,
        "h:mm AM/PM" => 18,
        "h:mm:ss AM/PM" => 19,
        "h:mm" => 20,
        "h:mm:ss" => 21,
        "m/d/yy h:mm" => 22,
        "mm:ss" => 45,
        "[h]:mm:ss" => 46,
        "mmss.0" => 47,
        "##0.0E+0" => 48,
        "@" => 49,
        _ => return None,
    };
    Some(id)
}

/// One ORIGINAL cellXf, inventoried in full so composed styled xfs can
/// inherit from it: complete attribute list in document order (namespace
/// declarations included) plus raw children (`<alignment>`,
/// `<protection>`), which ride along verbatim.
struct OriginalXf {
    attrs: Vec<(String, String)>,
    children: qualified::RawChildren,
}

/// One ORIGINAL font: what its start tag carries after the name (namespace
/// declarations, which its children may need) and its raw children.
#[derive(Default)]
struct OriginalFont {
    attrs: String,
    children: qualified::RawChildren,
}

/// The attributes of one start tag, in document order.
fn start_tag_attributes(tag: &str) -> SurgeryResult<Vec<(String, String)>> {
    let mut attrs = Vec::new();
    if let Event::Start(element) | Event::Empty(element) = Reader::from_str(tag).read_event()? {
        for attribute in element.attributes() {
            let attribute = attribute?;
            attrs.push((
                String::from_utf8_lossy(attribute.key.as_ref()).into_owned(),
                attribute_value(&attribute)?,
            ));
        }
    }
    Ok(attrs)
}

/// What a start tag writes after its name, as written: ` a="1" xmlns:k="…"`.
fn start_tag_attribute_text(tag: &str) -> &str {
    let inner = tag
        .strip_suffix("/>")
        .or_else(|| tag.strip_suffix('>'))
        .unwrap_or(tag);
    inner
        .find(char::is_whitespace)
        .map_or("", |at| inner[at..].trim_end())
}

/// Set (replace or append) one attribute in an ordered attribute list.
fn set_attr(attrs: &mut Vec<(String, String)>, name: &str, value: &str) {
    match attrs.iter_mut().find(|(attr, _)| attr == name) {
        Some((_, existing)) => *existing = value.to_string(),
        None => attrs.push((name.to_string(), value.to_string())),
    }
}

/// `val` attribute of the first `tag` child of the part's namespace.
fn child_val(children: &qualified::RawChildren, tag: &str) -> Option<String> {
    let attrs = start_tag_attributes(children.own(tag)?).ok()?;
    attribute(&attrs, "val").map(str::to_string)
}

/// `FFRRGGBB` for a model `#RRGGBB` color.
fn argb_from_hex(color: &str) -> String {
    format!("FF{}", color.trim_start_matches('#').to_ascii_uppercase())
}

/// A `<font>` element composed FROM an original font's raw children: the
/// aspects the model overrides (emphasis when set, color when set) are
/// replaced; everything else — size, name, family, scheme —
/// survives verbatim.
fn compose_font_xml(
    original: &OriginalFont,
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<bool>,
    color: Option<&str>,
) -> String {
    // Only the part's own children are replaced: `<k:b/>` of another
    // namespace is not this font's emphasis and rides along.
    let replaced: Vec<&str> = [
        (bold.is_some(), "b"),
        (italic.is_some(), "i"),
        (underline.is_some(), "u"),
        (color.is_some(), "color"),
    ]
    .into_iter()
    .filter_map(|(set, name)| set.then_some(name))
    .collect();
    let children = original.children.without(&replaced);
    // The original's namespace declarations come along: its children were
    // written under them.
    let mut xml = format!("<font{}>", original.attrs);
    if bold == Some(true) {
        xml.push_str("<b/>");
    }
    if italic == Some(true) {
        xml.push_str("<i/>");
    }
    if underline == Some(true) {
        xml.push_str("<u/>");
    }
    if let Some(color) = color {
        xml.push_str(&format!("<color rgb=\"{}\"/>", argb_from_hex(color)));
    }
    xml.push_str(&children);
    xml.push_str("</font>");
    xml
}

/// A `<font>` element for an appended composed xf, cloning the workbook's
/// default size and name so appended fonts render like the sheet's own.
/// Used when the styled cell had NO original xf to inherit a font from.
fn font_xml(
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<bool>,
    color: Option<&str>,
    sz: &str,
    name: &str,
) -> String {
    let mut xml = String::from("<font>");
    if bold == Some(true) {
        xml.push_str("<b/>");
    }
    if italic == Some(true) {
        xml.push_str("<i/>");
    }
    if underline == Some(true) {
        xml.push_str("<u/>");
    }
    xml.push_str(&format!("<sz val=\"{}\"/>", escape_xml(sz)));
    if let Some(color) = color {
        xml.push_str(&format!("<color rgb=\"{}\"/>", argb_from_hex(color)));
    }
    xml.push_str(&format!("<name val=\"{}\"/>", escape_xml(name)));
    xml.push_str("</font>");
    xml
}

/// A solid `<fill>` element for an appended composed xf.
fn fill_xml(color: &str) -> String {
    format!(
        "<fill><patternFill patternType=\"solid\"><fgColor rgb=\"{}\"/>\
         <bgColor indexed=\"64\"/></patternFill></fill>",
        argb_from_hex(color)
    )
}

/// A `<border>` element for an appended composed xf: the model's per-edge
/// state in ECMA-376 child order (left, right, top, bottom, diagonal),
/// edgeless sides emitted empty. Model border styles ARE ST_BorderStyle
/// values, so they serialize verbatim.
fn border_xml(borders: &SpreadsheetBorders) -> String {
    let edge = |name: &str, edge: &Option<SpreadsheetBorderEdge>| match edge {
        Some(edge) => format!(
            "<{name} style=\"{}\"><color rgb=\"{}\"/></{name}>",
            escape_xml(&edge.style),
            argb_from_hex(&edge.color)
        ),
        None => format!("<{name}/>"),
    };
    format!(
        "<border>{}{}{}{}<diagonal/></border>",
        edge("left", &borders.left),
        edge("right", &borders.right),
        edge("top", &borders.top),
        edge("bottom", &borders.bottom),
    )
}

/// The ECMA-376 vertical alignment for a model `align_v` value: the model
/// says "middle", ST_VerticalAlignment says "center"; top/bottom map
/// verbatim (as does any unknown legacy value — deterministic either way).
fn excel_vertical_alignment(align_v: &str) -> &str {
    match align_v {
        "middle" => "center",
        other => other,
    }
}

/// The attributes of an xf's own `<alignment>` child, in document order;
/// empty when it has none.
fn alignment_attrs(children: &qualified::RawChildren) -> Vec<(String, String)> {
    children
        .own("alignment")
        .and_then(|alignment| start_tag_attributes(alignment).ok())
        .unwrap_or_default()
}

/// Compose an xf's raw children with model alignment: the original
/// `<alignment>` attributes survive except the axes the model sets
/// (wrapText, indent, rotation all ride along), and the composed element
/// is emitted FIRST — CT_Xf's child sequence is (alignment?, protection?),
/// so it must precede a surviving `<protection>`. Without model alignment
/// the children pass through verbatim. An `alignment` of another namespace
/// is not the xf's and is left where it is.
fn compose_xf_children(
    original_children: &qualified::RawChildren,
    align_h: Option<&str>,
    align_v: Option<&str>,
) -> String {
    if align_h.is_none() && align_v.is_none() {
        return original_children.without(&[]);
    }
    let mut attrs = alignment_attrs(original_children);
    if let Some(h) = align_h {
        set_attr(&mut attrs, "horizontal", h);
    }
    if let Some(v) = align_v {
        set_attr(&mut attrs, "vertical", excel_vertical_alignment(v));
    }
    let rest = original_children.without(&["alignment"]);
    format!("<alignment{}/>{rest}", serialize_attributes(&attrs))
}

fn plan_styles(
    styles_xml: &str,
    format_codes: &BTreeSet<String>,
    styled_keys: &BTreeSet<StyledXfKey>,
) -> SurgeryResult<StylePlan> {
    if format_codes.is_empty() && styled_keys.is_empty() {
        return Ok(StylePlan {
            style_for_format: HashMap::new(),
            style_for_styled: HashMap::new(),
            updated_styles_xml: None,
            imported_xfs: Vec::new(),
        });
    }

    // Inventory the existing part, each collection found as the
    // styleSheet's own child and each entry by its expanded name, so an
    // element of another namespace is never counted or read: custom
    // numFmts; every cellXf's FULL attribute set and raw children (composed
    // styled xfs inherit from the original xf a styled cell carried) plus
    // which xf index already applies each numFmtId — only "plain" xfs
    // (default font/fill/border) are reusable; picking up a bold-red xf
    // just because its number format matches would restyle the cell. Fonts
    // are captured one by one so composed fonts can inherit the original
    // face, and fills and borders are counted (appended entries need ids
    // past the existing ones).
    let mut custom_numfmt_ids: HashMap<String, u32> = HashMap::new();
    let mut max_numfmt_id: u32 = 0;
    let mut xf_for_numfmt: HashMap<u32, u32> = HashMap::new();
    // numFmt elements also appear inside <dxf> blocks (conditional-format
    // styles) with ids that have no top-level <numFmts> entry. Reusing one
    // of those would leave a dangling numFmtId in an appended xf, so only
    // the top-level block feeds the reuse map; every id, wherever it is
    // written, still raises the allocation floor for collision safety.
    let mut reader = Reader::from_str(styles_xml);
    loop {
        match reader.read_event()? {
            Event::Start(element) | Event::Empty(element)
                if element.local_name().as_ref() == b"numFmt" =>
            {
                for attribute in element.attributes() {
                    let attribute = attribute?;
                    if attribute.key.as_ref() == b"numFmtId" {
                        if let Ok(id) = attribute_value(&attribute)?.parse::<u32>() {
                            max_numfmt_id = max_numfmt_id.max(id);
                        }
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    for item in qualified::items(styles_xml, "numFmts", "numFmt")? {
        let attrs = start_tag_attributes(&styles_xml[item.open])?;
        let id = attribute(&attrs, "numFmtId").and_then(|id| id.parse::<u32>().ok());
        if let (Some(id), Some(code)) = (id, attribute(&attrs, "formatCode")) {
            custom_numfmt_ids.entry(code.to_string()).or_insert(id);
        }
    }
    let original_fonts: Vec<OriginalFont> = qualified::items(styles_xml, "fonts", "font")?
        .into_iter()
        .map(|item| OriginalFont {
            attrs: start_tag_attribute_text(&styles_xml[item.open]).to_string(),
            children: item.children,
        })
        .collect();
    let fill_count = qualified::items(styles_xml, "fills", "fill")?.len() as u32;
    let border_count = qualified::items(styles_xml, "borders", "border")?.len() as u32;
    let mut original_xfs: Vec<OriginalXf> = Vec::new();
    for item in qualified::items(styles_xml, "cellXfs", "xf")? {
        let attrs = start_tag_attributes(&styles_xml[item.open])?;
        let attr_or_zero = |name: &str| attribute(&attrs, name).unwrap_or("0");
        let plain = ["fontId", "fillId", "borderId"]
            .iter()
            .all(|name| attr_or_zero(name) == "0");
        if plain {
            let numfmt_id = attr_or_zero("numFmtId").parse::<u32>().unwrap_or(0);
            xf_for_numfmt
                .entry(numfmt_id)
                .or_insert(original_xfs.len() as u32);
        }
        original_xfs.push(OriginalXf {
            attrs,
            children: item.children,
        });
    }
    let xf_count = original_xfs.len() as u32;
    let font_count = original_fonts.len() as u32;
    if xf_count == 0 {
        return Err("styles.xml has no cellXfs entries to append to".into());
    }

    // Resolve every needed format code to a numFmtId ONCE (format-only
    // cells and composed styled keys share codes; per-use allocation would
    // mint duplicate ids for the same code).
    let all_codes: BTreeSet<&String> = format_codes
        .iter()
        .chain(
            styled_keys
                .iter()
                .filter_map(|key| key.number_format.as_ref()),
        )
        .collect();
    let mut numfmt_for_code: HashMap<String, u32> = HashMap::new();
    let mut new_numfmts: Vec<(u32, String)> = Vec::new();
    let mut next_numfmt_id = max_numfmt_id.saturating_add(1).max(FIRST_CUSTOM_NUMFMT_ID);
    for code in all_codes {
        let numfmt_id = custom_numfmt_ids
            .get(code)
            .copied()
            .or_else(|| builtin_numfmt_id(code))
            .unwrap_or_else(|| {
                let id = next_numfmt_id;
                next_numfmt_id += 1;
                new_numfmts.push((id, code.clone()));
                id
            });
        numfmt_for_code.insert(code.clone(), numfmt_id);
    }

    // Format-only xfs: reuse a plain existing xf when one applies the
    // format, append otherwise (unchanged from the pre-styles behavior).
    let mut style_for_format = HashMap::new();
    let mut new_xfs: Vec<String> = Vec::new();
    let mut next_xf_index = xf_count;
    for code in format_codes {
        let numfmt_id = numfmt_for_code[code];
        let xf_index = match xf_for_numfmt.get(&numfmt_id) {
            Some(&index) => index,
            None => {
                let index = next_xf_index;
                next_xf_index += 1;
                new_xfs.push(format!(
                    "<xf numFmtId=\"{numfmt_id}\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\" applyNumberFormat=\"1\"/>"
                ));
                xf_for_numfmt.insert(numfmt_id, index);
                index
            }
        };
        style_for_format.insert(code.clone(), xf_index);
    }

    // Composed styled xfs: append-only — one font per distinct (base font,
    // color, font emphasis), one solid fill per color, one xf per key. A key
    // carrying an original xf inherits from it: attributes (number format,
    // border, fill, alignment flags), children (<alignment>), and the font
    // aspects the model does not override all survive — bolding a
    // currency-formatted or bordered cell must never strip the original
    // formatting.
    let no_font = OriginalFont::default();
    let default_font = original_fonts.first().unwrap_or(&no_font);
    let sz = child_val(&default_font.children, "sz").unwrap_or_else(|| "11".to_string());
    let name = child_val(&default_font.children, "name").unwrap_or_else(|| "Calibri".to_string());
    let mut style_for_styled: HashMap<StyledXfKey, u32> = HashMap::new();
    let mut font_for_aspects: HashMap<ComposedFontKey, u32> = HashMap::new();
    let mut new_fonts: Vec<String> = Vec::new();
    let mut fill_for_color: HashMap<String, u32> = HashMap::new();
    let mut new_fills: Vec<String> = Vec::new();
    let mut border_for_edges: HashMap<SpreadsheetBorders, u32> = HashMap::new();
    let mut new_borders: Vec<String> = Vec::new();
    for key in styled_keys {
        let original = key.original_xf.and_then(|index| {
            let found = original_xfs.get(index as usize);
            if found.is_none() {
                // A dangling s= index in the original sheet; nothing to
                // inherit, compose from the plain defaults.
                tracing::warn!(
                    target: "spreadsheet",
                    "styled cell references cellXf {index}, but styles.xml has {xf_count}"
                );
            }
            found
        });
        let original_u32 = |name: &str| {
            original
                .and_then(|xf| xf.attrs.iter().find(|(attr, _)| attr == name))
                .and_then(|(_, value)| value.parse::<u32>().ok())
                .unwrap_or(0)
        };

        let numfmt_id = key
            .number_format
            .as_ref()
            .map(|code| numfmt_for_code[code])
            .unwrap_or_else(|| original_u32("numFmtId"));
        let overrides_font = key.bold.is_some()
            || key.italic.is_some()
            || key.underline.is_some()
            || key.font_color.is_some();
        // Clearing an imported number format needs composition, but an
        // already-General cell with no other overrides is unchanged. Keep
        // its original style index through structural edits and undo.
        if let (Some(_), Some(index)) = (original, key.original_xf) {
            if numfmt_id == 0
                && original_u32("numFmtId") == 0
                && !overrides_font
                && key.fill_color.is_none()
                && key.borders.is_none()
                && key.align_h.is_none()
                && key.align_v.is_none()
            {
                style_for_styled.insert(key.clone(), index);
                continue;
            }
        }
        let font_id = if !overrides_font {
            original_u32("fontId")
        } else {
            let base_font = original.map(|_| original_u32("fontId"));
            *font_for_aspects
                .entry(ComposedFontKey {
                    base_font,
                    color: key.font_color.clone(),
                    bold: key.bold,
                    italic: key.italic,
                    underline: key.underline,
                })
                .or_insert_with(|| {
                    let id = font_count + new_fonts.len() as u32;
                    new_fonts.push(match base_font {
                        Some(index) => compose_font_xml(
                            original_fonts.get(index as usize).unwrap_or(&no_font),
                            key.bold,
                            key.italic,
                            key.underline,
                            key.font_color.as_deref(),
                        ),
                        None => font_xml(
                            key.bold,
                            key.italic,
                            key.underline,
                            key.font_color.as_deref(),
                            &sz,
                            &name,
                        ),
                    });
                    id
                })
        };
        let fill_id = match &key.fill_color {
            None => original_u32("fillId"),
            Some(color) => *fill_for_color.entry(color.clone()).or_insert_with(|| {
                let id = fill_count + new_fills.len() as u32;
                new_fills.push(fill_xml(color));
                id
            }),
        };
        // Model borders REPLACE the whole border element (per-edge state is
        // model-canonical); a key without model borders inherits the
        // original borderId — bordered cells the model only aligns or
        // recolors keep their original box.
        let border_id = match &key.borders {
            None => original_u32("borderId"),
            Some(borders) => *border_for_edges.entry(borders.clone()).or_insert_with(|| {
                let id = border_count + new_borders.len() as u32;
                new_borders.push(border_xml(borders));
                id
            }),
        };
        // Original attributes in document order (plain defaults when the
        // package never styled the cell), overridden ids swapped in, apply
        // flags set for what the model changed, original children riding
        // along — composed with model alignment when the key sets an axis
        // (the original <alignment> attributes the model does not touch
        // survive the merge).
        let mut attrs: Vec<(String, String)> = match original {
            Some(xf) => xf.attrs.clone(),
            None => vec![
                ("numFmtId".to_string(), "0".to_string()),
                ("fontId".to_string(), "0".to_string()),
                ("fillId".to_string(), "0".to_string()),
                ("borderId".to_string(), "0".to_string()),
                ("xfId".to_string(), "0".to_string()),
            ],
        };
        set_attr(&mut attrs, "numFmtId", &numfmt_id.to_string());
        set_attr(&mut attrs, "fontId", &font_id.to_string());
        set_attr(&mut attrs, "fillId", &fill_id.to_string());
        set_attr(&mut attrs, "borderId", &border_id.to_string());
        // The flag is forced only for MODEL-set formats; an inherited
        // original format keeps the original xf's own flags.
        if key.number_format.is_some() && numfmt_id != 0 {
            set_attr(&mut attrs, "applyNumberFormat", "1");
        }
        if overrides_font {
            set_attr(&mut attrs, "applyFont", "1");
        }
        if key.fill_color.is_some() {
            set_attr(&mut attrs, "applyFill", "1");
        }
        if key.borders.is_some() {
            set_attr(&mut attrs, "applyBorder", "1");
        }
        if key.align_h.is_some() || key.align_v.is_some() {
            set_attr(&mut attrs, "applyAlignment", "1");
        }
        let no_children = qualified::RawChildren::default();
        let children = compose_xf_children(
            original.map_or(&no_children, |xf| &xf.children),
            key.align_h.as_deref(),
            key.align_v.as_deref(),
        );
        let mut xf = format!("<xf{}", serialize_attributes(&attrs));
        match children.as_str() {
            "" => xf.push_str("/>"),
            children => {
                xf.push('>');
                xf.push_str(children);
                xf.push_str("</xf>");
            }
        }
        new_xfs.push(xf);
        style_for_styled.insert(key.clone(), next_xf_index);
        next_xf_index += 1;
    }
    if (!new_fonts.is_empty() && font_count == 0)
        || (!new_fills.is_empty() && fill_count == 0)
        || (!new_borders.is_empty() && border_count == 0)
    {
        // No fonts/fills/borders block to append into; the caller falls
        // back to the rebuilt writer rather than guessing at block
        // placement.
        return Err("styles.xml has no fonts/fills/borders blocks to append to".into());
    }

    if new_numfmts.is_empty()
        && new_xfs.is_empty()
        && new_fonts.is_empty()
        && new_fills.is_empty()
        && new_borders.is_empty()
    {
        return Ok(StylePlan {
            style_for_format,
            style_for_styled,
            updated_styles_xml: None,
            imported_xfs: Vec::new(),
        });
    }

    // Each collection is the styleSheet's own child, under whichever prefix
    // the part binds SpreadsheetML to; what is appended carries that prefix.
    let mut updated = styles_xml.to_string();
    if !new_numfmts.is_empty() {
        let elements: String = new_numfmts
            .iter()
            .map(|(id, code)| {
                format!(
                    "<numFmt numFmtId=\"{id}\" formatCode=\"{}\"/>",
                    escape_xml(code)
                )
            })
            .collect();
        let collection = format!(
            "<numFmts count=\"{}\">{elements}</numFmts>",
            new_numfmts.len()
        );
        match qualified::root_child(&updated, "numFmts")? {
            Some(numfmts) if numfmts.close.is_some() => {
                updated = append_to_collection(&updated, "numFmts", &elements, new_numfmts.len())?;
            }
            // Writers such as openpyxl emit an empty self-closing collection.
            // Expand it in place: adding a second collection loses the new IDs
            // in readers that honor the last numFmts element.
            Some(numfmts) => {
                let collection = qualified::qualify(&collection, &numfmts.prefix)?;
                updated.replace_range(numfmts.open, &collection);
            }
            // No numFmts block yet: it must be the first child of styleSheet.
            None => {
                let root = qualified::root(&updated, "styleSheet")?
                    .ok_or("styles.xml has no styleSheet element")?;
                let collection = qualified::qualify(&collection, &root.prefix)?;
                updated.insert_str(root.open.end, &collection);
            }
        }
    }
    for (collection, added) in [
        ("fonts", &new_fonts),
        ("fills", &new_fills),
        ("borders", &new_borders),
        ("cellXfs", &new_xfs),
    ] {
        if !added.is_empty() {
            updated = append_to_collection(&updated, collection, &added.concat(), added.len())?;
        }
    }

    Ok(StylePlan {
        style_for_format,
        style_for_styled,
        updated_styles_xml: Some(updated),
        imported_xfs: Vec::new(),
    })
}

/// Append `items` (`added` of them, written with unprefixed names) to the
/// styleSheet's `collection` child and raise its `count`.
fn append_to_collection(
    styles_xml: &str,
    collection: &str,
    items: &str,
    added: usize,
) -> SurgeryResult<String> {
    let missing = || format!("styles.xml has no closing {collection} tag to append to");
    let located = qualified::root_child(styles_xml, collection)?.ok_or_else(missing)?;
    let close = located.close.as_ref().ok_or_else(missing)?;
    let items = qualified::qualify(items, &located.prefix)?;
    let mut updated = styles_xml.to_string();
    // The end tag follows the start tag, so the start tag's span holds.
    updated.insert_str(close.start, &items);
    bump_count_attribute(&updated, located.open.clone(), added)
}

/// Bump the `count="N"` attribute in the start tag at `open`. Leaves the
/// XML unchanged when the tag carries no count attribute.
fn bump_count_attribute(
    xml: &str,
    open: std::ops::Range<usize>,
    added: usize,
) -> SurgeryResult<String> {
    let (start, tag_end) = (open.start, open.end);
    let Some(count_offset) = xml[start..tag_end].find("count=\"") else {
        return Ok(xml.to_string());
    };
    let value_start = start + count_offset + "count=\"".len();
    let value_end = value_start
        + xml[value_start..]
            .find('"')
            .ok_or("count attribute is unterminated")?;
    let current: usize = xml[value_start..value_end]
        .parse()
        .map_err(|error| format!("count attribute is not numeric: {error}"))?;
    Ok(format!(
        "{}{}{}",
        &xml[..value_start],
        current + added,
        &xml[value_end..]
    ))
}

// ── Workbook calc settings and calc-chain removal ──────────────────

/// Ensure `<calcPr>` carries `fullCalcOnLoad="1"` so Excel recalculates on
/// open (surgery rewrites cached values only for modeled cells).
fn set_full_calc_on_load(workbook_xml: &str) -> String {
    // The workbook's own `<calcPr>` child, under whichever prefix the part
    // binds SpreadsheetML to. A part the reader cannot follow is left alone.
    let child = |local: &str| qualified::root_child(workbook_xml, local).ok().flatten();
    if let Some(calc_pr) = child("calcPr") {
        let start = calc_pr.open.start;
        // The offset of the tag's closing `>`.
        let tag_end = calc_pr.open.len() - 1;
        let mut reader = Reader::from_str(&workbook_xml[calc_pr.open.clone()]);
        let element = match reader.read_event() {
            Ok(Event::Start(element) | Event::Empty(element)) => element,
            _ => return workbook_xml.to_string(),
        };
        match anchors::attribute_span(workbook_xml, &element, b"fullCalcOnLoad") {
            Ok(Some((value, _))) => {
                return format!(
                    "{}1{}",
                    &workbook_xml[..value.start],
                    &workbook_xml[value.end..]
                )
            }
            Ok(None) => {}
            Err(_) => return workbook_xml.to_string(),
        }
        let insert_at = if workbook_xml.as_bytes()[start + tag_end - 1] == b'/' {
            start + tag_end - 1
        } else {
            start + tag_end
        };
        return format!(
            "{} fullCalcOnLoad=\"1\"{}",
            &workbook_xml[..insert_at],
            &workbook_xml[insert_at..]
        );
    }
    // No calcPr: insert before the earliest actual schema successor,
    // spelled as the workbook element is. Keep all unrelated bytes intact.
    let Some(root) = qualified::root(workbook_xml, "workbook").ok().flatten() else {
        return workbook_xml.to_string();
    };
    let prefix = &root.prefix;
    let element = format!("<{prefix}calcPr fullCalcOnLoad=\"1\"/>");
    let mut next_child = None;
    for successor in WORKBOOK_CHILDREN_AFTER_DEFINED_NAMES.iter().skip(1) {
        match qualified::root_child(workbook_xml, successor) {
            Ok(Some(found)) => {
                next_child =
                    Some(next_child.map_or(found.open.start, |at: usize| at.min(found.open.start)));
            }
            Ok(None) => {}
            Err(_) => return workbook_xml.to_string(),
        }
    }
    let insert_at = next_child.or_else(|| workbook_xml.rfind(&format!("</{prefix}workbook")));
    match insert_at {
        Some(at) => format!("{}{element}{}", &workbook_xml[..at], &workbook_xml[at..]),
        None => workbook_xml.to_string(),
    }
}

/// Apply a literal worksheet tab color while preserving every unrelated
/// `sheetPr` child. `None` is an explicit clear; callers skip this helper
/// entirely when the ledger never changed the imported color.
fn set_worksheet_tab_color(xml: &str, color: Option<&str>) -> SurgeryResult<String> {
    // The color is a child of the sheet's own `<sheetPr>`.
    let mut without_color = String::with_capacity(xml.len());
    let mut cursor = 0;
    for tab_color in qualified::root_grandchildren(xml, "tabColor")? {
        without_color.push_str(&xml[cursor..tab_color.open.start]);
        cursor = tab_color.end();
    }
    without_color.push_str(&xml[cursor..]);
    let Some(color) = color else {
        return Ok(without_color);
    };
    let rgb = argb_from_hex(color);
    // Both are spelled as the element they join is.
    if let Some(sheet_pr) = qualified::root_child(&without_color, "sheetPr")? {
        let prefix = &sheet_pr.prefix;
        let open_end = sheet_pr.open.end;
        return Ok(match sheet_pr.close {
            Some(_) => format!(
                "{}<{prefix}tabColor rgb=\"{rgb}\"/>{}",
                &without_color[..open_end],
                &without_color[open_end..]
            ),
            // `<sheetPr …/>`: opened to take the color.
            None => format!(
                "{}><{prefix}tabColor rgb=\"{rgb}\"/></{prefix}sheetPr>{}",
                &without_color[..open_end - "/>".len()],
                &without_color[open_end..]
            ),
        });
    }
    let root =
        qualified::root(&without_color, "worksheet")?.ok_or("Worksheet root element is missing")?;
    let prefix = &root.prefix;
    Ok(format!(
        "{}<{prefix}sheetPr><{prefix}tabColor rgb=\"{rgb}\"/></{prefix}sheetPr>{}",
        &without_color[..root.open.end],
        &without_color[root.open.end..]
    ))
}

/// Freeze the first `rows` rows and `columns` columns of a worksheet, or
/// unfreeze it when both are zero. Only `<pane>` and what depends on it
/// changes: a view's `<selection>`s name the panes they sit in, so they are
/// written again, and a frozen view drops the scroll offset it was saved
/// with, because Excel counts the frozen rows and columns from that offset.
fn set_worksheet_freeze_panes(xml: &str, rows: u32, columns: u32) -> SurgeryResult<String> {
    let pane = freeze_pane_xml(rows, columns);
    let Some(views) = qualified::root_child(xml, "sheetViews")? else {
        if pane.is_empty() {
            return Ok(xml.to_string());
        }
        // CT_Worksheet order: sheetPr, dimension, sheetViews, ...
        let root = qualified::root(xml, "worksheet")?.ok_or("Worksheet root element is missing")?;
        let mut insert_at = root.open.end;
        for earlier in ["sheetPr", "dimension"] {
            if let Some(found) = qualified::root_child(xml, earlier)? {
                insert_at = insert_at.max(found.end());
            }
        }
        let views =
            format!("<sheetViews><sheetView workbookViewId=\"0\">{pane}</sheetView></sheetViews>");
        return Ok(format!(
            "{}{}{}",
            &xml[..insert_at],
            qualified::qualify(&views, &root.prefix)?,
            &xml[insert_at..]
        ));
    };
    let pane = qualified::qualify(&pane, &views.prefix)?;
    let mut patched = xml.to_string();
    // Last first, so the ranges of the views before stay valid.
    for view in qualified::items(xml, "sheetViews", "sheetView")?
        .into_iter()
        .rev()
    {
        let kept = view
            .children
            .without(&["pane", "selection", "pivotSelection"]);
        let tag = &xml[view.open.clone()];
        let self_closing = tag.ends_with("/>");
        let content_end = view.open.end + view.children.without(&[]).len();
        let mut attributes = start_tag_attributes(tag)?;
        if !pane.is_empty() {
            attributes.retain(|(name, _)| name != "topLeftCell");
        }
        let name = tag[1..]
            .split(|ch: char| ch.is_ascii_whitespace() || ch == '/' || ch == '>')
            .next()
            .unwrap_or("sheetView");
        let open = format!("<{name}{}>", serialize_attributes(&attributes));
        let close = if self_closing {
            format!("</{name}>")
        } else {
            String::new()
        };
        patched.replace_range(
            view.open.start..content_end,
            &format!("{open}{pane}{kept}{close}"),
        );
    }
    Ok(patched)
}

/// The `<pane>` for a freeze and an empty selection in each pane it makes,
/// as Excel writes them; nothing when there is nothing to freeze.
fn freeze_pane_xml(rows: u32, columns: u32) -> String {
    let split = |axis: &str, count: u32| match count {
        0 => String::new(),
        count => format!(" {axis}=\"{count}\""),
    };
    let (active, panes): (&str, &[&str]) = match (rows, columns) {
        (0, 0) => return String::new(),
        (_, 0) => ("bottomLeft", &["bottomLeft"]),
        (0, _) => ("topRight", &["topRight"]),
        _ => ("bottomRight", &["topRight", "bottomLeft", "bottomRight"]),
    };
    let selections: String = panes
        .iter()
        .map(|pane| format!("<selection pane=\"{pane}\"/>"))
        .collect();
    format!(
        "<pane{}{} topLeftCell=\"{}{}\" activePane=\"{active}\" state=\"frozen\"/>{selections}",
        split("xSplit", columns),
        split("ySplit", rows),
        column_label_one_based(columns as usize + 1),
        rows + 1
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_formulas_open_tag_declares_every_cell_it_fills() {
        let dynamic = r#"<f t="array" ref="C1:C2" cm="1">"#;
        // No file tag: plain, or an array formula over the cells filled.
        assert_eq!(formula_open_tag(None, None), "<f>");
        assert_eq!(
            formula_open_tag(None, Some("C1:C3")),
            r#"<f t="array" ref="C1:C3">"#
        );
        // The file's tag is kept as written while it covers them.
        for covered in [None, Some("C1:C2"), Some("C1:C1")] {
            assert_eq!(formula_open_tag(Some(dynamic), covered), dynamic);
        }
        // Past it, only the range changes, in either quoting.
        assert_eq!(
            formula_open_tag(Some(dynamic), Some("C1:D9")),
            r#"<f t="array" ref="C1:D9" cm="1">"#
        );
        assert_eq!(
            formula_open_tag(Some("<f ref='C1' t='array'>"), Some("C1:C4")),
            "<f ref='C1:C4' t='array'>"
        );
        // A tag whose range cannot be read declares nothing to keep.
        for unreadable in [
            r#"<f t="array">"#,
            r#"<f t="array" ref=C1>"#,
            r#"<f t="array" ref="?">"#,
        ] {
            assert!(
                formula_open_tag(Some(unreadable), Some("C1:C4")).contains(r#"ref="C1:C4""#),
                "{unreadable}"
            );
        }
    }

    #[test]
    fn handled_charts_without_a_recorded_origin_take_the_packages() {
        let origin = |chart: &str| SpreadsheetImportedChartOrigin {
            chart_part: format!("xl/charts/{chart}.xml"),
            drawing_part: "xl/drawings/drawing1.xml".into(),
            relationship_id: format!("rId_{chart}"),
        };
        let derived = || vec![Some(origin("chart1")), Some(origin("chart2"))];
        // An older import recorded the second chart without its origin.
        assert_eq!(
            fill_chart_origins(vec![Some(origin("chart1")), None], derived()),
            derived()
        );
        // No record at all: the package's enumeration is the answer.
        assert_eq!(fill_chart_origins(Vec::new(), derived()), derived());
        // A recorded origin wins over the re-derived one.
        assert_eq!(
            fill_chart_origins(
                vec![Some(origin("chart9")), Some(origin("chart2"))],
                derived()
            ),
            vec![Some(origin("chart9")), Some(origin("chart2"))]
        );
    }

    #[test]
    fn a_deleted_sheets_charts_are_found_through_its_drawing() {
        let part = PackagePart::held;
        let rels = |targets: &[(&str, &str)]| {
            let body: String = targets
                .iter()
                .enumerate()
                .map(|(index, (kind, target))| {
                    format!(
                        r#"<Relationship Id="rId{index}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}" Target="{target}"/>"#
                    )
                })
                .collect();
            format!(
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{body}</Relationships>"#
            )
        };
        let parts = [
            part(
                "xl/worksheets/_rels/sheet2.xml.rels",
                &rels(&[("drawing", "../drawings/drawing2.xml")]),
            ),
            part(
                "xl/drawings/_rels/drawing2.xml.rels",
                &rels(&[
                    ("chart", "../charts/chart3.xml"),
                    ("image", "../media/image1.png"),
                ]),
            ),
        ];
        let charts = chart_parts_of_sheets(&parts, &["xl/worksheets/sheet2.xml"]).unwrap();
        assert_eq!(charts, HashSet::from(["xl/charts/chart3.xml".to_string()]));
        assert!(chart_parts_of_sheets(&parts, &["xl/worksheets/sheet1.xml"])
            .unwrap()
            .is_empty());
    }

    #[test]
    fn legacy_error_displays_require_retained_error_kind_on_export() {
        let original = OriginalCell {
            style: None,
            cell_type: Some("e".into()),
            data_table_formula: None,
            array_formula: None,
            cached_value: "#VALUE!".into(),
            retained_inline: None,
            keeps_string_item: true,
            keeps_style: true,
        };
        let mut strings = SharedStrings::new(false);
        assert!(
            !text_value_cell("A1", "", "#VALUE!", None, None, &mut strings).contains("t=\"e\"")
        );
        assert!(
            text_value_cell("A1", "", "#VALUE!", None, Some(&original), &mut strings)
                .contains("t=\"e\"")
        );
        assert!(!text_value_cell(
            "A1",
            "",
            "#VALUE!",
            Some("s"),
            Some(&original),
            &mut strings
        )
        .contains("t=\"e\""));
        let mut cell = ModelCell {
            row: 1,
            col: 1,
            cell_ref: "A1".into(),
            display: "#VALUE!".into(),
            value_json: None,
            value_type: None,
            formula: Some("=NOPE(1)".into()),
            number_format: None,
            font_color: None,
            bold: None,
            italic: None,
            underline: None,
            fill_color: None,
            borders: None,
            align_h: None,
            align_v: None,
        };
        assert_eq!(formula_cached_value(&cell, None).0, " t=\"str\"");
        assert_eq!(formula_cached_value(&cell, Some(&original)).0, " t=\"e\"");
        cell.value_type = Some("s".into());
        assert_eq!(formula_cached_value(&cell, Some(&original)).0, " t=\"str\"");
    }

    /// A large part is unpacked when asked for, not held: it reads the same
    /// each time and an export that leaves it alone writes it unchanged. One
    /// that needed healing is held, since the package's copy is unhealed.
    #[test]
    fn a_large_part_is_left_in_the_package_and_still_read_and_written_whole() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.xlsx");
        let large = format!("<a>{}</a>", "x".repeat(PART_LEFT_IN_PACKAGE_BYTES));
        let unclean = format!("<a>{}\u{1}</a>", "y".repeat(PART_LEFT_IN_PACKAGE_BYTES));
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&source).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        for (name, text) in [
            ("small.xml", "<a/>"),
            ("large.xml", &large),
            ("unclean.xml", &unclean),
        ] {
            writer.start_file(name, options).unwrap();
            writer.write_all(text.as_bytes()).unwrap();
        }
        writer.finish().unwrap();

        let (parts, escaped) = read_package(&source).unwrap();
        let held: Vec<bool> = parts
            .iter()
            .map(|part| matches!(part.content, PartContent::Held(_)))
            .collect();
        assert_eq!(held, [true, false, true]);
        assert_eq!(escaped, ["unclean.xml"]);
        assert_eq!(parts[1].text().unwrap(), large);
        assert_eq!(parts[1].text().unwrap(), large);
        assert!(parts[2].text().unwrap().ends_with("_x0001_</a>"));

        let output = dir.path().join("output.xlsx");
        write_package(&output, &parts, BTreeMap::new(), &[]).unwrap();
        let (written, _) = read_package(&output).unwrap();
        assert_eq!(written[1].text().unwrap(), large);
    }

    /// OOXML lets a worksheet omit `c@r` (and `row@r`); position is then
    /// implied by order. The import resolves those cells, so the retained
    /// metadata must follow the same addresses — including the data-table
    /// formula the rebuild guard and the write check look for.
    #[test]
    fn implicit_cell_positions_keep_retained_cell_metadata() {
        let xml = r#"<worksheet><sheetData><row r="3"><c s="2"><v>1</v></c><c><f t="dataTable" ref="B3:C4" dt2D="1" r1="D2" r2="D3"/><v>10</v></c></row><row><c r="C4"><v>7</v></c></row></sheetData></worksheet>"#;
        let parsed = parse_original_sheet_data(xml).unwrap();
        assert_eq!(parsed.cells[&(1, 3)].style.as_deref(), Some("2"));
        assert!(parsed.cells[&(2, 3)].data_table_formula.is_some());
        assert_eq!(parsed.cells[&(2, 3)].cached_value, "10");
        assert_eq!(parsed.cells[&(3, 4)].cached_value, "7");
    }

    /// The chart injection assumes rust_xlsxwriter's part naming: charts at
    /// `xl/charts/chartN.xml`, drawings at `xl/drawings/drawingN.xml` with
    /// rels at `xl/drawings/_rels/drawingN.xml.rels`, drawings numbered
    /// sequentially over chart-bearing sheets in worksheet order. This test
    /// fails loudly if a crate upgrade changes any of that.
    #[test]
    fn donor_workbook_part_naming_matches_the_harvest_assumptions() {
        use crate::spreadsheet::ops::{
            SpreadsheetChartKind, SpreadsheetChartSeries, SpreadsheetChartSpec,
            SpreadsheetChartState,
        };
        use crate::storage::spreadsheet_model::SpreadsheetChartRow;
        let sheets = vec![
            ModelSheet {
                sheet_id: "s1".to_string(),
                name: "Plain".to_string(),
                tab_color: None,
                freeze_panes: (0, 0),
                cells: Vec::new(),
                widths: BTreeMap::new(),
                heights: BTreeMap::new(),
                notes: Vec::new(),
                array_ranges: HashMap::new(),
            },
            ModelSheet {
                sheet_id: "s2".to_string(),
                name: "Charted".to_string(),
                tab_color: None,
                freeze_panes: (0, 0),
                cells: vec![
                    ModelCell {
                        row: 1,
                        col: 2,
                        cell_ref: "B1".to_string(),
                        display: "10".to_string(),
                        value_json: Some(serde_json::json!(10.0)),
                        value_type: Some("n".into()),
                        formula: None,
                        number_format: None,
                        font_color: None,
                        bold: None,
                        italic: None,
                        underline: None,
                        fill_color: None,
                        borders: None,
                        align_h: None,
                        align_v: None,
                    },
                    ModelCell {
                        row: 2,
                        col: 2,
                        cell_ref: "B2".to_string(),
                        display: "20".to_string(),
                        value_json: Some(serde_json::json!(20.0)),
                        value_type: Some("n".into()),
                        formula: None,
                        number_format: None,
                        font_color: None,
                        bold: None,
                        italic: None,
                        underline: None,
                        fill_color: None,
                        borders: None,
                        align_h: None,
                        align_v: None,
                    },
                ],
                widths: BTreeMap::new(),
                heights: BTreeMap::new(),
                notes: Vec::new(),
                array_ranges: HashMap::new(),
            },
        ];
        let chart = SpreadsheetChartRow {
            sheet_id: "s2".to_string(),
            state: SpreadsheetChartState {
                id: "chart_test_1".to_string(),
                sheet_name: "Charted".to_string(),
                anchor_cell: "D2".to_string(),
                width_px: 480.0,
                height_px: 300.0,
                spec: SpreadsheetChartSpec {
                    kind: SpreadsheetChartKind::Column,
                    placement: None,
                    sparkline: None,
                    title: None,
                    categories: None,
                    series: vec![SpreadsheetChartSeries {
                        name: None,
                        values: "Charted!$B$1:$B$2".to_string(),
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
                created_at: "now".to_string(),
                updated_at: "now".to_string(),
            },
        };
        let charts_by_sheet = vec![SheetCharts {
            sheet_index: 1,
            charts: vec![chart],
        }];
        let donor = render_donor_workbook(&sheets, &charts_by_sheet).expect("donor renders");
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(donor)).expect("donor zip");
        for required in [
            "xl/charts/chart1.xml",
            "xl/drawings/drawing1.xml",
            "xl/drawings/_rels/drawing1.xml.rels",
        ] {
            assert!(
                archive.by_name(required).is_ok(),
                "donor part {required} missing — rust_xlsxwriter naming changed?"
            );
        }
        // The drawing rels reference the chart part relative to xl/drawings.
        let mut rels = String::new();
        archive
            .by_name("xl/drawings/_rels/drawing1.xml.rels")
            .unwrap()
            .read_to_string(&mut rels)
            .unwrap();
        assert!(
            rels.contains("Target=\"../charts/chart1.xml\""),
            "drawing rels target layout changed: {rels}"
        );
        // Fresh caches: donor sheet values are embedded in the chart XML.
        let mut chart_xml = String::new();
        archive
            .by_name("xl/charts/chart1.xml")
            .unwrap()
            .read_to_string(&mut chart_xml)
            .unwrap();
        assert!(
            chart_xml.contains("<c:numCache>"),
            "chart XML lost its numCache: {chart_xml}"
        );
    }

    #[test]
    fn remap_relationship_ids_applies_the_map_in_one_pass() {
        let mut map = HashMap::new();
        map.insert("rId1".to_string(), "rId2".to_string());
        map.insert("rId2".to_string(), "rId3".to_string());
        let fragment = r#"<a r:id="rId1"/><b r:id="rId2"/>"#;
        assert_eq!(
            remap_relationship_ids(fragment, &map),
            r#"<a r:id="rId2"/><b r:id="rId3"/>"#,
            "chained ids must not double-apply"
        );
    }

    #[test]
    fn worksheet_drawing_element_inserts_at_its_schema_slot() {
        let with_table_parts = "<worksheet><sheetData/><tableParts count=\"1\"/></worksheet>";
        assert_eq!(
            insert_worksheet_drawing_element(with_table_parts, "<drawing r:id=\"rId9\"/>").unwrap(),
            "<worksheet><sheetData/><drawing r:id=\"rId9\"/><tableParts count=\"1\"/></worksheet>"
        );
        let bare = "<worksheet><sheetData/></worksheet>";
        assert_eq!(
            insert_worksheet_drawing_element(bare, "<drawing r:id=\"rId9\"/>").unwrap(),
            "<worksheet><sheetData/><drawing r:id=\"rId9\"/></worksheet>"
        );
    }

    /// FINDING regression: a data-bar conditional format nests an
    /// `<extLst>` inside its `<cfRule>`; a substring minimum captured the
    /// insertion there and shipped `<drawing>` INSIDE the rule — Excel's
    /// repair dialog. Only TOP-LEVEL followers may take the insertion.
    #[test]
    fn worksheet_drawing_element_ignores_nested_follower_names() {
        let with_data_bar = "<worksheet><sheetData/>\
             <conditionalFormatting sqref=\"B1:B3\"><cfRule type=\"dataBar\" priority=\"1\">\
             <dataBar><cfvo type=\"min\"/><cfvo type=\"max\"/><color rgb=\"FF638EC6\"/></dataBar>\
             <extLst><ext uri=\"{B025F937-C7B1-47D3-B67F-A62EFF666E3E}\">\
             <x14:id>{DA7ABA51-0000-0000-0000-000000000001}</x14:id></ext></extLst>\
             </cfRule></conditionalFormatting></worksheet>";
        let updated =
            insert_worksheet_drawing_element(with_data_bar, "<drawing r:id=\"rId9\"/>").unwrap();
        assert!(
            updated.ends_with("</conditionalFormatting><drawing r:id=\"rId9\"/></worksheet>"),
            "drawing must land after the conditional formatting, at top level: {updated}"
        );

        // A TOP-LEVEL extLst still takes the insertion (drawing precedes it).
        let with_top_level_ext = "<worksheet><sheetData/>\
             <conditionalFormatting sqref=\"B1:B3\"><cfRule type=\"dataBar\" priority=\"1\">\
             <extLst><ext/></extLst></cfRule></conditionalFormatting>\
             <extLst><ext uri=\"{78C0D931-6437-407d-A8EE-F0AAD7539E65}\"/></extLst></worksheet>";
        let updated =
            insert_worksheet_drawing_element(with_top_level_ext, "<drawing r:id=\"rId9\"/>")
                .unwrap();
        assert!(
            updated.contains(
                "</conditionalFormatting><drawing r:id=\"rId9\"/><extLst><ext \
                 uri=\"{78C0D931-6437-407d-A8EE-F0AAD7539E65}\"/></extLst></worksheet>"
            ),
            "drawing must precede the top-level extLst only: {updated}"
        );

        // Malformed XML is an error (fallback to rebuild), never a guess.
        assert!(insert_worksheet_drawing_element("<worksheet><sheetData/>", "<drawing/>").is_err());
    }

    /// A donor anchor binds `a:` only on the donor's root. Spliced into a
    /// drawing whose root binds only `xdr`, it must carry the declarations.
    #[test]
    fn donor_anchors_bind_their_drawingml_prefixes() {
        let fragment = "<xdr:twoCellAnchor><xdr:xfrm><a:off x=\"0\" y=\"0\"/></xdr:xfrm>\
             </xdr:twoCellAnchor><xdr:oneCellAnchor editAs=\"oneCell\"><a:ext cx=\"0\" cy=\"0\"/>\
             </xdr:oneCellAnchor>";
        let drawing = |anchors: &str| {
            format!(
                "<xdr:wsDr xmlns:xdr=\"http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing\">{anchors}</xdr:wsDr>"
            )
        };
        assert_eq!(
            first_unbound_prefix(&drawing(fragment)).unwrap().as_deref(),
            Some("a")
        );
        let declared = declare_anchor_prefixes(fragment).unwrap();
        assert_eq!(first_unbound_prefix(&drawing(&declared)).unwrap(), None);
        assert!(declared.starts_with(&format!("<xdr:twoCellAnchor{DRAWING_ANCHOR_XMLNS}>")));
        assert!(declared.contains(&format!(
            "<xdr:oneCellAnchor editAs=\"oneCell\"{DRAWING_ANCHOR_XMLNS}>"
        )));
    }

    #[test]
    fn active_tab_remaps_with_the_sheets_order() {
        let workbook = r#"<workbook><bookViews><workbookView xWindow="240" activeTab="2"/></bookViews><sheets/></workbook>"#;
        // Sheet 2 moved to position 1.
        let remap: HashMap<usize, usize> = [(0, 0), (2, 1)].into();
        assert_eq!(
            remap_active_tab(workbook, &remap).unwrap(),
            r#"<workbook><bookViews><workbookView xWindow="240" activeTab="1"/></bookViews><sheets/></workbook>"#
        );
        // The active sheet was deleted: drop to 0 (Excel's default).
        let remap: HashMap<usize, usize> = [(0, 0), (1, 1)].into();
        assert_eq!(
            remap_active_tab(workbook, &remap).unwrap(),
            r#"<workbook><bookViews><workbookView xWindow="240" activeTab="0"/></bookViews><sheets/></workbook>"#
        );
        // No activeTab attribute: untouched.
        let plain = r#"<workbook><bookViews><workbookView xWindow="240"/></bookViews></workbook>"#;
        assert_eq!(remap_active_tab(plain, &remap).unwrap(), plain);
    }

    #[test]
    fn split_sheet_data_handles_populated_and_self_closing() {
        let populated =
            r#"<worksheet><cols/><sheetData><row r="1"/></sheetData><pageMargins/></worksheet>"#;
        let (before, after) = split_sheet_data(populated).unwrap();
        assert_eq!(before, "<worksheet><cols/>");
        assert_eq!(after, "<pageMargins/></worksheet>");

        let empty = r#"<worksheet><sheetData/></worksheet>"#;
        let (before, after) = split_sheet_data(empty).unwrap();
        assert_eq!(before, "<worksheet>");
        assert_eq!(after, "</worksheet>");
    }

    /// openpyxl's read_only mode trusts `<dimension>` and drops cells past
    /// it, so edits that extend the used range must grow it.
    #[test]
    fn dimension_ref_grows_only_past_the_cells() {
        let sheet = r#"<worksheet><dimension ref="A1:H63"/><sheetData/>"#;
        assert_eq!(
            grow_dimension_ref(sheet.to_string(), Some(((1, 1), (14, 63)))),
            r#"<worksheet><dimension ref="A1:N63"/><sheetData/>"#
        );
        assert_eq!(
            grow_dimension_ref(sheet.to_string(), Some(((2, 2), (3, 5)))),
            sheet
        );
        for untouched in [
            r#"<worksheet><dimension ref="A1:B2"></dimension><sheetData/>"#,
            r#"<worksheet><dimension spans="1"/><sheetData/>"#,
            r#"<worksheet><sheetData/>"#,
        ] {
            assert_eq!(
                grow_dimension_ref(untouched.to_string(), Some(((1, 1), (9, 9)))),
                untouched
            );
        }
        assert_eq!(
            grow_dimension_ref(
                r#"<worksheet><dimension ref="A1"/>"#.to_string(),
                Some(((1, 1), (4, 5)))
            ),
            r#"<worksheet><dimension ref="A1:D5"/>"#
        );
    }

    #[test]
    fn full_calc_on_load_patches_every_calc_pr_shape() {
        assert_eq!(
            set_full_calc_on_load(r#"<workbook><calcPr calcId="1"/></workbook>"#),
            r#"<workbook><calcPr calcId="1" fullCalcOnLoad="1"/></workbook>"#
        );
        assert_eq!(
            set_full_calc_on_load(r#"<workbook><calcPr fullCalcOnLoad="0"/></workbook>"#),
            r#"<workbook><calcPr fullCalcOnLoad="1"/></workbook>"#
        );
        assert_eq!(
            set_full_calc_on_load("<workbook><sheets/></workbook>"),
            r#"<workbook><sheets/><calcPr fullCalcOnLoad="1"/></workbook>"#
        );
    }

    #[test]
    fn full_calc_on_load_preserves_quotes_spacing_and_foreign_attributes() {
        for (before, after) in [
            (
                r#"<workbook><calcPr fullCalcOnLoad = '0'/></workbook>"#,
                r#"<workbook><calcPr fullCalcOnLoad = '1'/></workbook>"#,
            ),
            (
                r#"<workbook><calcPr fullCalcOnLoad = "0"></calcPr></workbook>"#,
                r#"<workbook><calcPr fullCalcOnLoad = "1"></calcPr></workbook>"#,
            ),
            (
                r#"<x:workbook xmlns:x="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><x:calcPr xmlns:k="urn:keep" k:fullCalcOnLoad='keep' fullCalcOnLoad='0'/></x:workbook>"#,
                r#"<x:workbook xmlns:x="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><x:calcPr xmlns:k="urn:keep" k:fullCalcOnLoad='keep' fullCalcOnLoad='1'/></x:workbook>"#,
            ),
        ] {
            assert_eq!(set_full_calc_on_load(before), after);
        }
    }

    #[test]
    fn workbook_sheet_relationship_ids_follow_namespace_and_refuse_ambiguity() {
        let xml = r#"<workbook xmlns:q="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Model" q:id="r1"/></sheets></workbook>"#;
        assert_eq!(parse_workbook_sheets(xml).unwrap()[0].relationship_id, "r1");
        let wrong = xml.replace(
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
            "urn:wrong",
        );
        assert!(parse_workbook_sheets(&wrong).is_err());
        let ambiguous = xml.replace("<sheet name=", "<sheet xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" r:id=\"r2\" name=");
        assert!(parse_workbook_sheets(&ambiguous).is_err());
    }

    #[test]
    fn shared_strings_seed_keeps_original_indices_and_reuses_plain_entries() {
        let original = r#"<?xml version="1.0"?><sst xmlns="x" count="4" uniqueCount="3"><si><t>Alpha</t></si><si><r><rPr><b/></rPr><t>Rich</t></r><r><t> Text</t></r></si><si><t xml:space="preserve"> padded </t></si></sst>"#;
        let mut table = SharedStrings::new(true);
        table.seed_from_original(original).unwrap();

        // Every original entry holds its slot, rich text verbatim.
        assert_eq!(table.ordered.len(), 3);
        assert!(table.ordered[1].contains("<rPr><b/></rPr>"));

        // Plain entries are reused by index; rich text never matches, so a
        // model cell with its concatenated text appends a new entry.
        assert_eq!(
            table.string_cell("A1", "", "Alpha"),
            r#"<c r="A1" t="s"><v>0</v></c>"#
        );
        assert_eq!(
            table.string_cell("A2", "", " padded "),
            r#"<c r="A2" t="s"><v>2</v></c>"#
        );
        assert_eq!(
            table.string_cell("A3", "", "Rich Text"),
            r#"<c r="A3" t="s"><v>3</v></c>"#
        );
        // Only the new item is added; the original text is otherwise kept.
        assert_eq!(
            table.updated_xml().unwrap(),
            original
                .replace("</sst>", "<si><t>Rich Text</t></si></sst>")
                .replace(
                    r#"count="4" uniqueCount="3""#,
                    r#"count="7" uniqueCount="4""#
                )
        );
    }

    #[test]
    fn plan_styles_expands_empty_numfmts_in_place() {
        let styles = r#"<styleSheet xmlns="x"><numFmts count="0"/><fonts count="1"><font/></fonts><cellXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/></cellXfs></styleSheet>"#;
        let formats = BTreeSet::from(["yyyy-mm-dd".to_string()]);
        let updated = plan_styles(styles, &formats, &BTreeSet::new())
            .unwrap()
            .updated_styles_xml
            .unwrap();
        assert_eq!(updated.matches("<numFmts").count(), 1);
        assert!(updated.contains(
            r#"<numFmts count="1"><numFmt numFmtId="164" formatCode="yyyy-mm-dd"/></numFmts>"#
        ));
        // The next pass resolves the format through the one collection.
        assert!(plan_styles(&updated, &formats, &BTreeSet::new())
            .unwrap()
            .updated_styles_xml
            .is_none());
    }

    #[test]
    fn plan_styles_appends_without_disturbing_existing_entries() {
        let styles = r#"<styleSheet xmlns="x"><numFmts count="1"><numFmt numFmtId="164" formatCode="0.0%"/></numFmts><fonts count="1"><font/></fonts><cellXfs count="2"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/><xf numFmtId="164" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/></cellXfs></styleSheet>"#;

        // Existing custom format reuses its xf; nothing is rewritten.
        let no_styles = BTreeSet::new();
        let existing: BTreeSet<String> = ["0.0%".to_string()].into();
        let plan = plan_styles(styles, &existing, &no_styles).unwrap();
        assert_eq!(plan.style_for_format["0.0%"], 1);
        assert!(plan.updated_styles_xml.is_none());

        // A new custom format appends a numFmt and an xf, bumping counts.
        let novel: BTreeSet<String> = ["0.000".to_string()].into();
        let plan = plan_styles(styles, &novel, &no_styles).unwrap();
        assert_eq!(plan.style_for_format["0.000"], 2);
        let updated = plan.updated_styles_xml.unwrap();
        assert!(updated.contains(r#"<numFmt numFmtId="164" formatCode="0.0%"/>"#));
        assert!(updated.contains(r#"formatCode="0.000""#));
        assert!(updated.contains(r#"<numFmts count="2">"#));
        assert!(updated.contains(r#"<cellXfs count="3">"#));

        // A builtin format needs no numFmt element, only an xf.
        let builtin: BTreeSet<String> = ["0.00%".to_string()].into();
        let plan = plan_styles(styles, &builtin, &no_styles).unwrap();
        assert_eq!(plan.style_for_format["0.00%"], 2);
        let updated = plan.updated_styles_xml.unwrap();
        assert!(!updated.contains(r#"formatCode="0.00%""#));
        assert!(updated.contains(r#"<xf numFmtId="10""#));
    }

    #[test]
    fn plan_styles_composes_fonts_fills_and_number_formats() {
        let styles = r#"<styleSheet xmlns="x"><numFmts count="1"><numFmt numFmtId="164" formatCode="0.0%"/></numFmts><fonts count="1"><font><sz val="10"/><name val="Arial"/></font></fonts><fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills><cellXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/></cellXfs></styleSheet>"#;

        let composed = StyledXfKey {
            original_xf: None,
            number_format: Some("0.0%".to_string()),
            font_color: Some("#0000FF".to_string()),
            bold: Some(true),
            fill_color: Some("#FFF2CC".to_string()),
            ..Default::default()
        };
        let font_only = StyledXfKey {
            original_xf: None,
            font_color: Some("#008000".to_string()),
            ..Default::default()
        };
        let keys: BTreeSet<StyledXfKey> = [composed.clone(), font_only.clone()].into();
        let plan = plan_styles(styles, &BTreeSet::new(), &keys).unwrap();

        // One xf per key, appended past the existing single xf (BTreeSet
        // order puts font_only first: None < Some on number_format); the
        // composed one reuses the existing custom numFmt id.
        let updated = plan.updated_styles_xml.unwrap();
        assert_eq!(plan.style_for_styled[&font_only], 1);
        assert_eq!(plan.style_for_styled[&composed], 2);
        assert!(
            updated.contains(
                r#"<font><b/><sz val="10"/><color rgb="FF0000FF"/><name val="Arial"/></font>"#
            ),
            "appended font clones the default face: {updated}"
        );
        assert!(
            updated.contains(
                r#"<font><sz val="10"/><color rgb="FF008000"/><name val="Arial"/></font>"#
            ),
            "non-bold font has no <b/>: {updated}"
        );
        assert!(
            updated.contains(
                r#"<fill><patternFill patternType="solid"><fgColor rgb="FFFFF2CC"/><bgColor indexed="64"/></patternFill></fill>"#
            ),
            "solid fill appended: {updated}"
        );
        assert!(
            updated.contains(r#"numFmtId="164" fontId="2" fillId="2" borderId="0" xfId="0" applyNumberFormat="1" applyFont="1" applyFill="1""#),
            "composed xf carries format AND font AND fill: {updated}"
        );
        assert!(updated.contains(r#"<fonts count="3">"#), "{updated}");
        assert!(updated.contains(r#"<fills count="3">"#), "{updated}");
        assert!(updated.contains(r#"<cellXfs count="3">"#), "{updated}");
        // No duplicate numFmt for the reused code.
        assert_eq!(updated.matches("formatCode=\"0.0%\"").count(), 1);
    }

    #[test]
    fn composed_font_emphasis_preserves_absent_aspects_and_applies_clear_directives() {
        let children = r#"<b/><i/><u/><sz val="9"/><name val="Georgia"/>"#;
        let original = &OriginalFont {
            attrs: String::new(),
            children: qualified::RawChildren::from_fragment(children),
        };
        assert_eq!(
            compose_font_xml(original, None, None, None, None),
            format!("<font>{children}</font>")
        );
        assert_eq!(
            compose_font_xml(
                original,
                Some(false),
                Some(false),
                Some(true),
                Some("#112233"),
            ),
            r#"<font><u/><color rgb="FF112233"/><sz val="9"/><name val="Georgia"/></font>"#
        );
    }

    /// FINDING regression: the composed styled xf hardcoded
    /// numFmtId=0/fillId=0/borderId=0, so bolding (or AutoColoring) a cell
    /// whose ORIGINAL styling had a date/currency format, border, or fill
    /// silently stripped that original formatting on export. The composed
    /// xf must inherit every aspect the model does not override.
    #[test]
    fn model_general_clears_imported_number_format_without_losing_other_styles() {
        let cell = ModelCell {
            row: 1,
            col: 1,
            cell_ref: "A1".into(),
            display: "0".into(),
            value_json: Some(serde_json::json!(0)),
            value_type: Some("n".into()),
            formula: None,
            number_format: None,
            font_color: None,
            bold: None,
            italic: None,
            underline: None,
            fill_color: None,
            borders: None,
            align_h: None,
            align_v: None,
        };
        let styles = r#"<styleSheet xmlns="x"><fonts count="2"><font/><font><name val="Georgia"/></font></fonts><fills count="3"><fill/><fill/><fill/></fills><cellXfs count="2"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/><xf numFmtId="2" fontId="1" fillId="2" borderId="3" xfId="0" applyNumberFormat="1"><alignment horizontal="center"/></xf></cellXfs></styleSheet>"#;
        let imported = crate::spreadsheet::xlsx_import::imported_cell_xfs(styles, None).unwrap();
        let StyleChoice::Composed(key) = cell.style_choice(Some(1), &imported) else {
            panic!("General must override the original format");
        };
        assert_eq!(key.number_format.as_deref(), Some("General"));
        // The centering the file gave the cell is not an edit.
        assert_eq!(key.align_h, None);
        let plan = plan_styles(styles, &BTreeSet::new(), &[(*key).clone()].into()).unwrap();
        let updated = plan.updated_styles_xml.as_deref().unwrap();
        assert!(
            updated.contains(r#"numFmtId="0" fontId="1" fillId="2" borderId="3""#),
            "{updated}"
        );
        assert!(updated.contains(r#"<alignment horizontal="center"/>"#));
        let original = OriginalCell {
            style: Some("1".into()),
            cell_type: None,
            data_table_formula: None,
            array_formula: None,
            cached_value: "0".into(),
            retained_inline: None,
            keeps_string_item: true,
            // Clearing the format was a ledger edit of the cell.
            keeps_style: false,
        };
        let xml = serialize_cell(
            &cell,
            Some(&original),
            None,
            &plan,
            &mut SharedStrings::new(false),
        );
        assert!(
            xml.contains(&format!("s=\"{}\"", plan.style_for_styled[&key])),
            "{xml}"
        );
    }

    #[test]
    fn plan_styles_inherits_original_xf_aspects_the_model_does_not_override() {
        let styles = r#"<styleSheet xmlns="x"><numFmts count="1"><numFmt numFmtId="165" formatCode="$#,##0.00"/></numFmts><fonts count="2"><font><sz val="10"/><name val="Arial"/></font><font><i/><sz val="9"/><color theme="1"/><name val="Georgia"/></font></fonts><fills count="3"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill><fill><patternFill patternType="solid"><fgColor rgb="FFEEEEEE"/></patternFill></fill></fills><cellXfs count="2"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/><xf numFmtId="165" fontId="1" fillId="2" borderId="3" xfId="0" applyNumberFormat="1" applyBorder="1" applyAlignment="1"><alignment horizontal="center"/></xf></cellXfs></styleSheet>"#;

        let bolded = StyledXfKey {
            original_xf: Some(1),
            bold: Some(true),
            ..Default::default()
        };
        let recolored = StyledXfKey {
            original_xf: Some(1),
            font_color: Some("#008000".to_string()),
            ..Default::default()
        };
        let keys: BTreeSet<StyledXfKey> = [bolded.clone(), recolored.clone()].into();
        let plan = plan_styles(styles, &BTreeSet::new(), &keys).unwrap();
        let updated = plan.updated_styles_xml.unwrap();

        // The composed xfs keep the original number format, fill, border,
        // alignment flags AND the <alignment> child; only fontId changes.
        for key in [&bolded, &recolored] {
            assert!(
                plan.style_for_styled[key] >= 2,
                "appended past the existing xfs"
            );
        }
        assert!(
            updated.contains(r#"numFmtId="165" fontId="2" fillId="2" borderId="3" xfId="0" applyNumberFormat="1" applyBorder="1" applyAlignment="1" applyFont="1"><alignment horizontal="center"/></xf>"#),
            "composed xf must inherit the original aspects: {updated}"
        );
        // The bolded font inherits the ORIGINAL face (italic, 9pt,
        // Georgia, theme color) and adds <b/>.
        assert!(
            updated.contains(
                r#"<font><b/><i/><sz val="9"/><color theme="1"/><name val="Georgia"/></font>"#
            ),
            "composed bold font must inherit the original face: {updated}"
        );
        // The recolored font swaps ONLY the color; boldness (absent) and
        // face survive.
        assert!(
            updated.contains(
                r#"<font><color rgb="FF008000"/><i/><sz val="9"/><name val="Georgia"/></font>"#
            ),
            "composed colored font must replace only the color: {updated}"
        );
        assert!(updated.contains(r#"<fonts count="4">"#), "{updated}");
        // No new fill was appended — the original fill is inherited by id.
        assert!(updated.contains(r#"<fills count="3">"#), "{updated}");
        assert!(updated.contains(r#"<cellXfs count="4">"#), "{updated}");
    }

    /// Slice-2 composition: model borders append ONE deduped border
    /// element per distinct edge set (applyBorder set, everything else
    /// inherited); model alignment merges its axes over the original
    /// `<alignment>` attributes (applyAlignment set, original borderId
    /// inherited — aligning a bordered cell must not strip its box).
    #[test]
    fn plan_styles_composes_borders_and_alignment() {
        let styles = r#"<styleSheet xmlns="x"><fonts count="1"><font><sz val="10"/><name val="Arial"/></font></fonts><fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills><borders count="2"><border><left/><right/><top/><bottom/><diagonal/></border><border><left style="thin"><color auto="1"/></left><right style="thin"><color auto="1"/></right><top style="thin"><color auto="1"/></top><bottom style="thin"><color auto="1"/></bottom><diagonal/></border></borders><cellXfs count="2"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/><xf numFmtId="0" fontId="0" fillId="0" borderId="1" xfId="0" applyBorder="1" applyAlignment="1"><alignment horizontal="left" wrapText="1"/></xf></cellXfs></styleSheet>"#;

        let outline = SpreadsheetBorders {
            top: Some(SpreadsheetBorderEdge {
                style: "medium".to_string(),
                color: "#000000".to_string(),
            }),
            right: Some(SpreadsheetBorderEdge {
                style: "medium".to_string(),
                color: "#000000".to_string(),
            }),
            bottom: Some(SpreadsheetBorderEdge {
                style: "double".to_string(),
                color: "#FF0000".to_string(),
            }),
            left: Some(SpreadsheetBorderEdge {
                style: "medium".to_string(),
                color: "#000000".to_string(),
            }),
        };
        // Two keys share the same edge set -> ONE appended border element.
        let bordered = StyledXfKey {
            original_xf: None,
            borders: Some(outline.clone()),
            ..Default::default()
        };
        let bordered_bold = StyledXfKey {
            original_xf: None,
            bold: Some(true),
            borders: Some(outline.clone()),
            ..Default::default()
        };
        // Alignment ONLY, over an original xf that is bordered and already
        // left-aligned with wrapText.
        let centered = StyledXfKey {
            original_xf: Some(1),
            align_h: Some("center".to_string()),
            align_v: Some("middle".to_string()),
            ..Default::default()
        };
        let keys: BTreeSet<StyledXfKey> =
            [bordered.clone(), bordered_bold.clone(), centered.clone()].into();
        let plan = plan_styles(styles, &BTreeSet::new(), &keys).unwrap();
        let updated = plan.updated_styles_xml.unwrap();

        // ONE border element for the shared edge set, in ECMA child order,
        // appended past the existing two.
        assert_eq!(
            updated.matches(r#"<border><left style="medium"><color rgb="FF000000"/></left><right style="medium"><color rgb="FF000000"/></right><top style="medium"><color rgb="FF000000"/></top><bottom style="double"><color rgb="FFFF0000"/></bottom><diagonal/></border>"#).count(),
            1,
            "shared edge sets dedup to one border element: {updated}"
        );
        assert!(updated.contains(r#"<borders count="3">"#), "{updated}");
        assert!(
            updated.contains(r#"borderId="2" xfId="0" applyBorder="1"/>"#),
            "bordered xf points at the appended element: {updated}"
        );
        // The alignment-only xf inherits borderId=1 and merges the model
        // axes over the original attributes (wrapText survives, horizontal
        // is overridden, model "middle" maps to vertical="center").
        assert!(
            updated.contains(r#"borderId="1" xfId="0" applyBorder="1" applyAlignment="1"><alignment horizontal="center" wrapText="1" vertical="center"/></xf>"#),
            "aligned xf inherits the border and merges alignment: {updated}"
        );
        // Both bordered keys resolve to xfs; the bold one also got a font.
        assert!(plan.style_for_styled[&bordered] >= 2);
        assert_ne!(
            plan.style_for_styled[&bordered],
            plan.style_for_styled[&bordered_bold]
        );
        assert!(plan.style_for_styled[&centered] >= 2);
        assert!(updated.contains(r#"<cellXfs count="5">"#), "{updated}");
    }

    /// A legal start/end-tag `<alignment ...></alignment>` in an original
    /// xf's children must be removed as ONE element when model alignment
    /// composes over it. The old whole-tail "/>" scan matched the FOLLOWING
    /// sibling — deleting `<protection>` along with the pair — or, with no
    /// following sibling, matched nothing and left a duplicate alignment.
    #[test]
    fn compose_xf_children_replaces_a_start_end_alignment_pair() {
        let original = &qualified::RawChildren::from_fragment(
            r#"<alignment wrapText="1"></alignment><protection locked="0"/>"#,
        );
        let composed = compose_xf_children(original, Some("center"), Some("middle"));
        assert_eq!(
            composed.matches("<alignment").count(),
            1,
            "exactly one alignment child: {composed}"
        );
        assert_eq!(
            composed,
            r#"<alignment wrapText="1" horizontal="center" vertical="center"/><protection locked="0"/>"#,
            "protection survives the alignment replacement"
        );

        // The pair as the LAST child: nothing after it to mis-match.
        let composed = compose_xf_children(
            &qualified::RawChildren::from_fragment(r#"<alignment wrapText="1"></alignment>"#),
            Some("center"),
            None,
        );
        assert_eq!(composed, r#"<alignment wrapText="1" horizontal="center"/>"#);
    }

    /// A styles part with no `<borders>` block cannot take appended border
    /// elements; the plan must error so the caller falls back to the
    /// rebuilt writer instead of guessing at block placement.
    #[test]
    fn plan_styles_errors_when_borders_block_is_missing() {
        let styles = r#"<styleSheet xmlns="x"><fonts count="1"><font/></fonts><fills count="1"><fill/></fills><cellXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/></cellXfs></styleSheet>"#;
        let keys: BTreeSet<StyledXfKey> = [StyledXfKey {
            borders: Some(SpreadsheetBorders {
                top: Some(SpreadsheetBorderEdge {
                    style: "thin".to_string(),
                    color: "#000000".to_string(),
                }),
                ..Default::default()
            }),
            ..Default::default()
        }]
        .into();
        let error = match plan_styles(styles, &BTreeSet::new(), &keys) {
            Err(error) => error,
            Ok(_) => panic!("a missing borders block must fail the plan"),
        };
        assert!(
            error.to_string().contains("borders"),
            "names the missing block: {error}"
        );
    }

    #[test]
    fn patch_cols_is_identity_without_model_widths_or_mapping() {
        let before = r#"<worksheet><cols><col min="1" max="3" width="30" customWidth="1"/></cols>"#;
        assert_eq!(
            patch_cols_xml(before, &AxisMap::identity(), &BTreeMap::new()).unwrap(),
            before,
            "no model widths and an identity map must keep the segment byte-identical"
        );

        // A non-identity map that never touches the ranged columns is also
        // byte-identical.
        let mut map = AxisMap::identity();
        map.insert(10, 2);
        assert_eq!(
            patch_cols_xml(before, &map, &BTreeMap::new()).unwrap(),
            before,
            "a map that leaves the ranges in place must keep the segment byte-identical"
        );
    }

    #[test]
    fn unchanged_imported_pixels_keep_exact_column_width_attributes() {
        let before = r#"<worksheet><cols><col min="1" max="3" width="160.7109375" customWidth="1" style="7"/></cols>"#;
        let widths = BTreeMap::from([(1, 1130.0), (2, 1130.0), (3, 1130.0)]);
        assert_eq!(
            patch_cols_xml(before, &AxisMap::identity(), &widths).unwrap(),
            before
        );
        let resized = BTreeMap::from([(1, 1130.0), (2, 145.0), (3, 1130.0)]);
        let after = patch_cols_xml(before, &AxisMap::identity(), &resized).unwrap();
        assert!(after.contains(r#"min="1" max="1" width="160.7109375""#));
        assert!(after.contains(r#"min="3" max="3" width="160.7109375""#));
        assert!(after.contains(r#"min="2" max="2" style="7" width="20" customWidth="1""#));
    }

    #[test]
    fn patch_cols_splits_ranges_and_overrides_model_columns() {
        // Original range 1..=3 (width 30); the model resized column 2 to
        // 145 px -> Excel width (145-5)/7 = 20.
        let before = r#"<worksheet><cols><col min="1" max="3" width="30" customWidth="1" style="7"/></cols>"#;
        let widths = BTreeMap::from([(2u32, 145.0f64)]);
        let patched = patch_cols_xml(before, &AxisMap::identity(), &widths).unwrap();
        assert_eq!(
            patched,
            r#"<worksheet><cols><col min="1" max="1" width="30" customWidth="1" style="7"/><col min="2" max="2" style="7" width="20" customWidth="1"/><col min="3" max="3" width="30" customWidth="1" style="7"/></cols>"#,
            "the overridden column keeps its style but takes the model width"
        );
    }

    #[test]
    fn patch_cols_inserts_a_cols_element_when_the_sheet_has_none() {
        let before = r#"<worksheet><sheetFormatPr defaultRowHeight="15"/>"#;
        let widths = BTreeMap::from([(1u32, 75.0f64), (4u32, 12.0f64)]);
        let patched = patch_cols_xml(before, &AxisMap::identity(), &widths).unwrap();
        // 75 px -> width 10; 12 px is below the 5 px base -> clamps to 1.
        assert_eq!(
            patched,
            r#"<worksheet><sheetFormatPr defaultRowHeight="15"/><cols><col min="1" max="1" width="10" customWidth="1"/><col min="4" max="4" width="1" customWidth="1"/></cols>"#
        );
    }

    #[test]
    fn patch_cols_remaps_ranges_across_structural_column_edits() {
        // Range 1..=4; a column inserted before column 2 splits it, a
        // deleted column 5 (current space, i.e. original 4) trims it.
        let before = r#"<worksheet><cols><col min="1" max="4" width="18" customWidth="1"/></cols>"#;
        let mut map = AxisMap::identity();
        map.insert(2, 1); // originals 2..4 -> 3..5
        map.delete(5, 1); // original 4 (now 5) deleted
        let patched = patch_cols_xml(before, &map, &BTreeMap::new()).unwrap();
        assert_eq!(
            patched,
            r#"<worksheet><cols><col min="1" max="1" width="18" customWidth="1"/><col min="3" max="4" width="18" customWidth="1"/></cols>"#,
            "ranges must split around the inserted column and drop the deleted one"
        );

        // Deleting every ranged column removes the element entirely.
        let mut wipe = AxisMap::identity();
        wipe.delete(1, 4);
        assert_eq!(
            patch_cols_xml(before, &wipe, &BTreeMap::new()).unwrap(),
            "<worksheet>",
            "an empty cols element is schema-invalid and must be dropped"
        );
    }

    #[test]
    fn resolve_workbook_target_normalizes_relative_and_absolute() {
        use super::super::xlsx_import::resolve_workbook_target;
        for target in [
            "worksheets/sheet1.xml",
            "./worksheets/sheet1.xml",
            "/xl/worksheets/sheet1.xml",
            "../xl/worksheets/./sheet1.xml",
        ] {
            assert_eq!(
                resolve_workbook_target(target).unwrap(),
                "xl/worksheets/sheet1.xml"
            );
        }
    }

    // ── AxisMap mapping math ───────────────────────────────────────

    #[test]
    fn data_table_mapping_preserves_unaffected_xml_and_translates_each_reference() {
        let formula = "<f t='dataTable'  ref = 'A3:B4' dt2D=\"1\" r1='D2' r2=\"$D$3\" ca='1' extra='ref=&quot;opaque&quot;'/ >".replace("/ >", "/>");
        let mut maps = SheetMaps::identity();
        maps.rows.insert(100, 1);
        maps.cols.delete(100, 1);
        assert_eq!(
            remap_data_table_formula(&formula, "A3", &maps).unwrap(),
            formula
        );
        maps.rows.insert(3, 2);
        maps.cols.insert(1, 1);
        assert_eq!(
            remap_data_table_formula(&formula, "A3", &maps).unwrap(),
            formula
                .replace("A3:B4", "B5:C6")
                .replace("D2", "E2")
                .replace("$D$3", "$E$5")
        );

        // Real META geometry: one input precedes an insertion and the other
        // follows it. Inputs must not inherit the result rectangle's offset.
        let meta = "<f t=\"dataTable\" ref=\"I95:O101\" dt2D=\"1\" dtr=\"1\" r1=\"Y4\" r2=\"Y19\" ca=\"1\"/>";
        let mut maps = SheetMaps::identity();
        maps.rows.insert(10, 2);
        assert_eq!(
            remap_data_table_formula(meta, "I95", &maps).unwrap(),
            meta.replace("I95:O101", "I97:O103").replace("Y19", "Y21")
        );
    }

    #[test]
    fn data_table_mapping_rejects_split_deleted_and_unparseable_references() {
        let formula = "<f t=\"dataTable\" ref=\"A3:B4\" r1=\"D2\" r2=\"D3\"/>";
        for (axis, at, delete) in [
            ("row", 4, false),
            ("row", 4, true),
            ("row", 2, true),
            ("col", 2, true),
        ] {
            let mut maps = SheetMaps::identity();
            let axis = if axis == "row" {
                &mut maps.rows
            } else {
                &mut maps.cols
            };
            if delete {
                axis.delete(at, 1);
            } else {
                axis.insert(at, 1);
            }
            assert!(remap_data_table_formula(formula, "A3", &maps).is_err());
        }
        let mut maps = SheetMaps::identity();
        maps.rows.insert(100, 1);
        for malformed in [
            formula.replace("A3:B4", "A3:B4:C5"),
            formula.replace("D2", "Other!D2"),
            formula.replace("D2", "D0"),
            formula.replace(" ref=\"A3:B4\"", ""),
        ] {
            assert!(
                remap_data_table_formula(&malformed, "A3", &maps).is_err(),
                "{malformed}"
            );
        }
        maps.rows.insert(1, 1_048_576);
        assert!(remap_data_table_formula(formula, "A3", &maps).is_err());
    }

    #[test]
    fn axis_map_insert_shifts_at_and_after_only() {
        let mut map = AxisMap::identity();
        map.insert(3, 2);
        assert_eq!(map.forward(1), Some(1), "before the insertion point");
        assert_eq!(map.forward(2), Some(2));
        assert_eq!(map.forward(3), Some(5), "at the insertion point");
        assert_eq!(map.forward(10), Some(12), "after the insertion point");
        assert_eq!(map.inverse(5), Some(3));
        assert_eq!(map.inverse(3), None, "inserted positions have no original");
        assert_eq!(map.inverse(4), None);
        assert_eq!(map.inverse(2), Some(2));
        assert_eq!(map.inverse_range(2, 6), vec![(2, 2), (3, 4)]);
        assert!(map.inverse_range(3, 4).is_empty());
    }

    #[test]
    fn axis_map_delete_drops_band_and_shifts_after() {
        let mut map = AxisMap::identity();
        map.delete(2, 3); // originals 2..=4 gone
        assert_eq!(map.forward(1), Some(1));
        assert_eq!(map.forward(2), None);
        assert_eq!(map.forward(4), None);
        assert_eq!(map.forward(5), Some(2));
        assert_eq!(map.forward(100), Some(97));
        assert_eq!(map.inverse(2), Some(5));
        assert_eq!(map.inverse(1), Some(1));
    }

    #[test]
    fn axis_map_sequential_operations_compose() {
        // Insert 2 rows at 3, then delete rows 1..=2 (current space), then
        // insert 1 row at 4.
        let mut map = AxisMap::identity();
        map.insert(3, 2);
        map.delete(1, 2); // originals 1..=2 deleted
        map.insert(4, 1);
        // Original 3: +2 (insert) -> 5, -2 (delete) -> 3, before 4 -> 3.
        assert_eq!(map.forward(3), Some(3));
        // Original 4: +2 -> 6, -2 -> 4, at 4 -> +1 -> 5.
        assert_eq!(map.forward(4), Some(5));
        assert_eq!(map.forward(1), None);
        assert_eq!(map.forward(2), None);
        assert_eq!(map.inverse(3), Some(3));
        assert_eq!(map.inverse(5), Some(4));
        assert_eq!(
            map.inverse(4),
            None,
            "the row inserted at 4 has no original"
        );
    }

    #[test]
    fn axis_map_delete_overlapping_earlier_insert_restores_identity_prefix() {
        // Insert 2 at 3, then delete the same band: an undo batch replayed
        // as its own operations. The map must return to identity.
        let mut map = AxisMap::identity();
        map.insert(3, 2);
        map.delete(3, 2);
        assert!(
            map.is_identity(),
            "insert then delete of the same band must coalesce to identity: {map:?}"
        );
    }

    #[test]
    fn axis_map_delete_spanning_original_and_inserted_indices() {
        // Insert 1 at 3 (originals 3.. shift to 4..), then delete the
        // current band 2..=4: original 2 (current 2), the inserted row
        // (current 3), and original 3 (current 4) all go.
        let mut map = AxisMap::identity();
        map.insert(3, 1);
        map.delete(2, 3);
        assert_eq!(map.forward(1), Some(1));
        assert_eq!(map.forward(2), None);
        assert_eq!(map.forward(3), None);
        assert_eq!(map.forward(4), Some(2));
        assert_eq!(map.inverse(2), Some(4));
    }

    #[test]
    fn axis_map_range_remap_splits_and_drops() {
        let mut map = AxisMap::identity();
        map.insert(3, 2); // split inside 1..=5
        assert_eq!(map.map_range(1, 5), vec![(1, 2), (5, 7)]);

        let mut map = AxisMap::identity();
        map.delete(2, 2); // originals 2..=3 dropped from 1..=5
        assert_eq!(map.map_range(1, 5), vec![(1, 1), (2, 3)]);

        let map = AxisMap::identity();
        assert_eq!(map.map_range(4, 9), vec![(4, 9)]);
    }

    // ── Sheet tracking replay ──────────────────────────────────────

    fn batch_at(
        sequence: i64,
        operations: Vec<SpreadsheetModelOperation>,
    ) -> SpreadsheetLedgerBatch {
        SpreadsheetLedgerBatch {
            sequence,
            operations,
            undo_of_sequence: None,
            redo_of_sequence: None,
            post_sheets: Vec::new(),
        }
    }

    fn undo_batch(
        sequence: i64,
        undo_of: i64,
        operations: Vec<SpreadsheetModelOperation>,
    ) -> SpreadsheetLedgerBatch {
        SpreadsheetLedgerBatch {
            undo_of_sequence: Some(undo_of),
            ..batch_at(sequence, operations)
        }
    }

    fn redo_batch(
        sequence: i64,
        redo_of: i64,
        operations: Vec<SpreadsheetModelOperation>,
    ) -> SpreadsheetLedgerBatch {
        SpreadsheetLedgerBatch {
            redo_of_sequence: Some(redo_of),
            ..batch_at(sequence, operations)
        }
    }

    /// Plain enabled batch with a unique monotonic sequence.
    fn batch(operations: Vec<SpreadsheetModelOperation>) -> SpreadsheetLedgerBatch {
        use std::sync::atomic::{AtomicI64, Ordering};
        static SEQUENCE: AtomicI64 = AtomicI64::new(1_000);
        batch_at(SEQUENCE.fetch_add(1, Ordering::Relaxed), operations)
    }

    #[test]
    fn sheet_tracking_replays_add_rename_delete_in_order() {
        let package = vec!["Inputs".to_string(), "Summary".to_string()];
        let batches = vec![
            batch(vec![SpreadsheetModelOperation::RenameSheet {
                old: "Inputs".to_string(),
                new: "Assumptions".to_string(),
            }]),
            batch(vec![SpreadsheetModelOperation::AddSheet {
                name: "Scratch".to_string(),
                index: Some(1),
            }]),
            batch(vec![SpreadsheetModelOperation::DeleteSheet {
                name: "Summary".to_string(),
            }]),
        ];
        let tracked = replay_sheet_tracking(&package, &batches).unwrap();
        let summary: Vec<(&str, Option<usize>)> = tracked
            .iter()
            .map(|entry| (entry.name.as_str(), entry.origin))
            .collect();
        assert_eq!(
            summary,
            vec![("Assumptions", Some(0)), ("Scratch", None)],
            "rename keeps the package origin, add has none, delete removes"
        );
    }

    #[test]
    fn sheet_tracking_replays_move_copy_and_tab_color() {
        let package = vec!["A".to_string(), "B".to_string(), "C".to_string()];
        let batches = vec![batch(vec![
            SpreadsheetModelOperation::MoveSheet {
                name: "C".to_string(),
                index: 0,
            },
            SpreadsheetModelOperation::CopySheet {
                source: "A".to_string(),
                name: "A (2)".to_string(),
                index: 2,
            },
            SpreadsheetModelOperation::SetSheetTabColor {
                name: "A (2)".to_string(),
                color: Some("#0000FF".to_string()),
            },
        ])];
        let tracked = replay_sheet_tracking(&package, &batches).unwrap();
        let summary: Vec<(&str, Option<usize>)> = tracked
            .iter()
            .map(|entry| (entry.name.as_str(), entry.origin))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("C", Some(2)),
                ("A", Some(0)),
                ("A (2)", None),
                ("B", Some(1)),
            ]
        );
        assert_eq!(
            tracked[2].tab_color_override,
            Some(Some("#0000FF".to_string()))
        );
    }

    #[test]
    fn replacements_with_an_unbound_prefix_are_refused_before_commit() {
        let refusal = |name: &str, xml: &str| {
            let mut replacements = BTreeMap::from([(name.to_string(), xml.as_bytes().to_vec())]);
            ensure_replacements_well_formed(&mut replacements)
                .expect_err("an unbound prefix must refuse the export")
                .to_string()
        };
        // `r` is healed only where earlier exports left it unbound.
        assert_eq!(
            refusal(
                "xl/drawings/drawing1.xml",
                r#"<xdr:wsDr xmlns:xdr="x"><c:chart xmlns:c="c" r:id="rId1"/></xdr:wsDr>"#
            ),
            "Patched part xl/drawings/drawing1.xml is not well-formed: prefix r is not declared"
        );
        assert!(refusal(
            "xl/workbook.xml",
            r#"<workbook xmlns="x"><sheets><q:sheet name="A"/></sheets></workbook>"#
        )
        .contains("prefix q is not declared"));
        // Healing `r` must not hide a second unbound prefix.
        assert!(refusal(
            "xl/worksheets/sheet1.xml",
            r#"<worksheet xmlns="x"><drawing r:id="rId1"/><q:x/></worksheet>"#
        )
        .contains("prefix q is not declared"));
        // A character XML 1.0 forbids is a writer's bug, never shipped.
        assert_eq!(
            refusal(
                "xl/sharedStrings.xml",
                "<sst xmlns=\"x\"><si><t>a\u{B}b</t></si></sst>"
            ),
            "Patched part xl/sharedStrings.xml is not well-formed: character U+000B is not \
             allowed in XML"
        );

        let mut replacements = BTreeMap::new();
        replacements.insert(
            "xl/worksheets/sheet1.xml".to_string(),
            format!(
                r#"<worksheet xmlns="x"><drawing r:id="rId1" xmlns:r="{RELATIONSHIPS_XMLNS}"/></worksheet>"#
            )
            .into_bytes(),
        );
        replacements.insert(
            "xl/workbook.xml".to_string(),
            format!(
                r#"<workbook xmlns="x" xmlns:r="{RELATIONSHIPS_XMLNS}"><sheets><sheet name="A" sheetId="1" r:id="rId1"/></sheets></workbook>"#
            )
            .into_bytes(),
        );
        replacements.insert("xl/media/image1.png".to_string(), b"\x89PNG".to_vec());
        let before = replacements.clone();
        ensure_replacements_well_formed(&mut replacements).expect("bound prefixes pass");
        assert_eq!(replacements, before, "a bound part is never rewritten");
    }

    #[test]
    fn an_unbound_relationships_prefix_is_declared_on_the_root() {
        let mut replacements = BTreeMap::from([
            (
                "xl/workbook.xml".to_string(),
                br#"<?xml version="1.0"?>
<workbook xmlns="x"><sheets><sheet name="A" sheetId="1" r:id="rId1"/></sheets></workbook>"#
                    .to_vec(),
            ),
            (
                "xl/worksheets/sheet1.xml".to_string(),
                br#"<worksheet xmlns="x"><sheetData/><drawing r:id="rId1"/></worksheet>"#.to_vec(),
            ),
            // A byte-order mark, which the reader's positions do not count.
            (
                "xl/worksheets/sheet2.xml".to_string(),
                "\u{FEFF}<?xml version=\"1.0\"?><worksheet><drawing r:id=\"rId1\"/></worksheet>"
                    .into(),
            ),
        ]);
        let healed =
            ensure_replacements_well_formed(&mut replacements).expect("an unbound r is healed");
        assert_eq!(
            healed,
            [
                "xl/workbook.xml",
                "xl/worksheets/sheet1.xml",
                "xl/worksheets/sheet2.xml"
            ]
        );
        let text = |name: &str| String::from_utf8(replacements[name].clone()).unwrap();
        assert_eq!(
            text("xl/workbook.xml"),
            format!(
                r#"<?xml version="1.0"?>
<workbook xmlns:r="{RELATIONSHIPS_XMLNS}" xmlns="x"><sheets><sheet name="A" sheetId="1" r:id="rId1"/></sheets></workbook>"#
            )
        );
        assert_eq!(
            text("xl/worksheets/sheet1.xml"),
            format!(
                r#"<worksheet xmlns:r="{RELATIONSHIPS_XMLNS}" xmlns="x"><sheetData/><drawing r:id="rId1"/></worksheet>"#
            )
        );
        assert_eq!(
            text("xl/worksheets/sheet2.xml"),
            format!(
                "\u{FEFF}<?xml version=\"1.0\"?><worksheet xmlns:r=\"{RELATIONSHIPS_XMLNS}\"><drawing r:id=\"rId1\"/></worksheet>"
            )
        );
    }

    #[test]
    fn worksheet_freeze_patch_sets_replaces_and_clears() {
        // No view yet: one is added where the schema puts it.
        assert_eq!(
            set_worksheet_freeze_panes(
                r#"<worksheet xmlns="x"><sheetPr/><dimension ref="A1"/><sheetData/></worksheet>"#,
                1,
                0
            )
            .unwrap(),
            r#"<worksheet xmlns="x"><sheetPr/><dimension ref="A1"/><sheetViews><sheetView workbookViewId="0"><pane ySplit="1" topLeftCell="A2" activePane="bottomLeft" state="frozen"/><selection pane="bottomLeft"/></sheetView></sheetViews><sheetData/></worksheet>"#
        );
        // An existing view keeps its other settings and unknown children. Its
        // scroll offset goes: Excel would freeze row 40 instead of row 1.
        let view = r#"<worksheet xmlns="x"><sheetViews><sheetView showGridLines="0" topLeftCell="A40" workbookViewId="0"><selection activeCell="B7" sqref="B7"/><extLst/></sheetView></sheetViews><sheetData/></worksheet>"#;
        let frozen = set_worksheet_freeze_panes(view, 2, 1).unwrap();
        assert_eq!(
            frozen,
            r#"<worksheet xmlns="x"><sheetViews><sheetView showGridLines="0" workbookViewId="0"><pane xSplit="1" ySplit="2" topLeftCell="B3" activePane="bottomRight" state="frozen"/><selection pane="topRight"/><selection pane="bottomLeft"/><selection pane="bottomRight"/><extLst/></sheetView></sheetViews><sheetData/></worksheet>"#
        );
        let replaced = set_worksheet_freeze_panes(&frozen, 0, 3).unwrap();
        assert_eq!(replaced.matches("<pane ").count(), 1);
        assert!(replaced.contains(
            r#"<pane xSplit="3" topLeftCell="D1" activePane="topRight" state="frozen"/><selection pane="topRight"/>"#
        ));
        let cleared = set_worksheet_freeze_panes(&replaced, 0, 0).unwrap();
        assert!(!cleared.contains("pane"), "{cleared}");
        assert!(cleared.contains("<extLst/>"), "{cleared}");
        // A self-closing view is opened, in the part's own spelling.
        assert_eq!(
            set_worksheet_freeze_panes(
                r#"<x:worksheet xmlns:x="m"><x:sheetViews><x:sheetView workbookViewId="0"/></x:sheetViews><x:sheetData/></x:worksheet>"#,
                1,
                0
            )
            .unwrap(),
            r#"<x:worksheet xmlns:x="m"><x:sheetViews><x:sheetView workbookViewId="0"><x:pane ySplit="1" topLeftCell="A2" activePane="bottomLeft" state="frozen"/><x:selection pane="bottomLeft"/></x:sheetView></x:sheetViews><x:sheetData/></x:worksheet>"#
        );
    }

    #[test]
    fn worksheet_tab_color_patch_sets_replaces_and_clears() {
        let bare = r#"<worksheet xmlns="x"><sheetData/></worksheet>"#;
        let set = set_worksheet_tab_color(bare, Some("#0000FF")).unwrap();
        assert!(set.contains(r#"<sheetPr><tabColor rgb="FF0000FF"/></sheetPr>"#));
        let replaced = set_worksheet_tab_color(&set, Some("#ED7D31")).unwrap();
        assert_eq!(replaced.matches("<tabColor").count(), 1);
        assert!(replaced.contains(r#"rgb="FFED7D31""#));
        let cleared = set_worksheet_tab_color(&replaced, None).unwrap();
        assert!(!cleared.contains("<tabColor"));
    }

    /// `<sheetProtection` starts with `<sheetPr`: a prefix match patched the
    /// tab color into it and wrote an unbalanced `</sheetPr>`.
    #[test]
    fn worksheet_tab_color_patch_skips_sheet_protection() {
        assert_eq!(
            set_worksheet_tab_color(
                r#"<worksheet xmlns="x"><sheetData/><sheetProtection sheet="1"/></worksheet>"#,
                Some("#0000FF")
            )
            .unwrap(),
            r#"<worksheet xmlns="x"><sheetPr><tabColor rgb="FF0000FF"/></sheetPr><sheetData/><sheetProtection sheet="1"/></worksheet>"#
        );
        // A real sheetPr still patches in place, in either shape.
        assert_eq!(
            set_worksheet_tab_color(
                r#"<worksheet xmlns="x"><sheetPr filterMode="0"/><sheetData/><sheetProtection sheet="1"/></worksheet>"#,
                Some("#0000FF")
            )
            .unwrap(),
            r#"<worksheet xmlns="x"><sheetPr filterMode="0"><tabColor rgb="FF0000FF"/></sheetPr><sheetData/><sheetProtection sheet="1"/></worksheet>"#
        );
        assert_eq!(
            set_worksheet_tab_color(
                r#"<worksheet xmlns="x"><sheetPr codeName="S"><outlinePr/></sheetPr><sheetData/></worksheet>"#,
                Some("#0000FF")
            )
            .unwrap(),
            r#"<worksheet xmlns="x"><sheetPr codeName="S"><tabColor rgb="FF0000FF"/><outlinePr/></sheetPr><sheetData/></worksheet>"#
        );
    }

    /// The workbook and sheet writers under a prefix: each finds its element
    /// by namespace and spells what it adds as that element is spelled.
    #[test]
    fn workbook_and_tab_color_writers_follow_a_prefixed_part() {
        let workbook = concat!(
            r#"<x:workbook xmlns:x="m" xmlns:r="r"><x:bookViews>"#,
            r#"<x:workbookView activeTab="1"/></x:bookViews><x:sheets>"#,
            r#"<x:sheet name="A" sheetId="1" r:id="rId1"/></x:sheets><x:definedNames>"#,
            r#"<x:definedName name="Gone" localSheetId="0">A!$A$1</x:definedName>"#,
            r#"<x:definedName name="Kept" localSheetId="1">B!$A$1</x:definedName>"#,
            r#"</x:definedNames><x:calcPr/></x:workbook>"#,
        );
        let replaced =
            replace_sheets_block(workbook, r#"<sheet name="B" sheetId="2" r:id="rId2"/>"#).unwrap();
        assert!(
            replaced
                .contains(r#"<x:sheets><x:sheet name="B" sheetId="2" r:id="rId2"/></x:sheets>"#),
            "{replaced}"
        );
        let remap = HashMap::from([(1usize, 0usize)]);
        let renamed = remap_defined_names(&replaced, &remap).unwrap();
        assert!(!renamed.contains("Gone"), "{renamed}");
        assert!(
            renamed
                .contains(r#"<x:definedName name="Kept" localSheetId="0">B!$A$1</x:definedName>"#),
            "{renamed}"
        );
        assert!(remap_active_tab(&renamed, &remap)
            .unwrap()
            .contains(r#"<x:workbookView activeTab="0"/>"#),);
        // A same-named element of another namespace is not the workbook's.
        let foreign =
            r#"<x:workbook xmlns:x="m" xmlns:o="o"><o:sheets><o:sheet/></o:sheets></x:workbook>"#;
        assert!(replace_sheets_block(foreign, "").is_err());

        let scoped = [SpreadsheetNamedRange {
            name: "Local".into(),
            range_ref: "C!$A$1".into(),
            sheet_name: "C".into(),
            scope_sheet_name: Some("C".into()),
            hidden: false,
        }];
        let added = [(2usize, "C")];
        let name = r#"<x:definedName name="Local" localSheetId="2">C!$A$1</x:definedName>"#;
        // Into the collection, into an empty one, and into a new one where
        // the schema puts it.
        assert!(add_scoped_defined_names(&renamed, &scoped, &added)
            .unwrap()
            .contains(&format!(
                "</x:definedName>{name}</x:definedNames><x:calcPr/>"
            )));
        assert_eq!(
            add_scoped_defined_names(
                r#"<x:workbook xmlns:x="m"><x:definedNames/><x:calcPr/></x:workbook>"#,
                &scoped,
                &added
            )
            .unwrap(),
            format!(
                r#"<x:workbook xmlns:x="m"><x:definedNames>{name}</x:definedNames><x:calcPr/></x:workbook>"#
            )
        );
        assert_eq!(
            add_scoped_defined_names(
                r#"<x:workbook xmlns:x="m"><x:sheets/><x:calcPr/></x:workbook>"#,
                &scoped,
                &added
            )
            .unwrap(),
            format!(
                r#"<x:workbook xmlns:x="m"><x:sheets/><x:definedNames>{name}</x:definedNames><x:calcPr/></x:workbook>"#
            )
        );
        assert_eq!(
            add_scoped_defined_names(
                r#"<x:workbook xmlns:x="m"><x:sheets/></x:workbook>"#,
                &scoped,
                &added
            )
            .unwrap(),
            format!(
                r#"<x:workbook xmlns:x="m"><x:sheets/><x:definedNames>{name}</x:definedNames></x:workbook>"#
            )
        );

        let color = |sheet: &str| set_worksheet_tab_color(sheet, Some("#0000FF")).unwrap();
        assert_eq!(
            color(
                r#"<x:worksheet xmlns:x="m"><x:sheetData/><x:sheetProtection sheet="1"/></x:worksheet>"#
            ),
            r#"<x:worksheet xmlns:x="m"><x:sheetPr><x:tabColor rgb="FF0000FF"/></x:sheetPr><x:sheetData/><x:sheetProtection sheet="1"/></x:worksheet>"#
        );
        assert_eq!(
            color(
                r#"<x:worksheet xmlns:x="m"><x:sheetPr filterMode="0"/><x:sheetData/></x:worksheet>"#
            ),
            r#"<x:worksheet xmlns:x="m"><x:sheetPr filterMode="0"><x:tabColor rgb="FF0000FF"/></x:sheetPr><x:sheetData/></x:worksheet>"#
        );
        let replaced = color(
            r#"<x:worksheet xmlns:x="m"><x:sheetPr><x:tabColor theme="4"/><x:outlinePr/></x:sheetPr><x:sheetData/></x:worksheet>"#,
        );
        assert_eq!(
            replaced,
            r#"<x:worksheet xmlns:x="m"><x:sheetPr><x:tabColor rgb="FF0000FF"/><x:outlinePr/></x:sheetPr><x:sheetData/></x:worksheet>"#
        );
        assert_eq!(
            set_worksheet_tab_color(&replaced, None).unwrap(),
            r#"<x:worksheet xmlns:x="m"><x:sheetPr><x:outlinePr/></x:sheetPr><x:sheetData/></x:worksheet>"#
        );

        // A sheet's drawing is found under either spelling, so a second
        // chart joins it instead of adding a second drawing.
        for sheet in [
            r#"<worksheet xmlns="m" xmlns:r="r"><sheetData/><drawing r:id="rId3"/></worksheet>"#,
            r#"<x:worksheet xmlns:x="m" xmlns:r="r"><x:sheetData/><x:drawing r:id="rId3"/></x:worksheet>"#,
        ] {
            assert_eq!(existing_drawing_rel_id(sheet).as_deref(), Some("rId3"));
        }
    }

    #[test]
    fn sheet_tracking_scopes_structural_ops_to_their_sheet() {
        let package = vec!["A".to_string(), "B".to_string()];
        let batches = vec![batch(vec![
            SpreadsheetModelOperation::InsertRows {
                sheet_name: "A".to_string(),
                row: 1,
                count: 3,
            },
            SpreadsheetModelOperation::DeleteCols {
                sheet_name: "B".to_string(),
                col: 2,
                count: 1,
            },
        ])];
        let tracked = replay_sheet_tracking(&package, &batches).unwrap();
        assert_eq!(tracked[0].maps.rows.forward(1), Some(4));
        assert!(tracked[0].maps.cols.is_identity());
        assert_eq!(tracked[1].maps.cols.forward(2), None);
        assert!(tracked[1].maps.rows.is_identity());
    }

    #[test]
    fn sheet_tracking_follows_renames_for_later_ops_and_learns_ids() {
        let package = vec!["Data".to_string()];
        let batches = vec![
            SpreadsheetLedgerBatch {
                post_sheets: vec![("sheet_id_1".to_string(), "Numbers".to_string())],
                ..batch_at(
                    1,
                    vec![SpreadsheetModelOperation::RenameSheet {
                        old: "Data".to_string(),
                        new: "Numbers".to_string(),
                    }],
                )
            },
            // Later ops may reference the sheet by its DuckDB id.
            batch(vec![SpreadsheetModelOperation::InsertRows {
                sheet_name: "sheet_id_1".to_string(),
                row: 2,
                count: 1,
            }]),
        ];
        let tracked = replay_sheet_tracking(&package, &batches).unwrap();
        assert_eq!(tracked[0].name, "Numbers");
        assert_eq!(tracked[0].id.as_deref(), Some("sheet_id_1"));
        assert_eq!(tracked[0].maps.rows.forward(2), Some(3));
    }

    #[test]
    fn sheet_tracking_errors_on_unknown_sheet_and_post_state_divergence() {
        let package = vec!["Only".to_string()];
        let unknown = vec![batch(vec![SpreadsheetModelOperation::InsertRows {
            sheet_name: "Ghost".to_string(),
            row: 1,
            count: 1,
        }])];
        assert!(replay_sheet_tracking(&package, &unknown).is_err());

        let diverged = vec![SpreadsheetLedgerBatch {
            post_sheets: vec![("id".to_string(), "SomethingElse".to_string())],
            ..batch_at(1, Vec::new())
        }];
        assert!(replay_sheet_tracking(&package, &diverged).is_err());
    }

    // ── Undo/redo batch cancellation ───────────────────────────────

    fn delete_rows(row: u32, count: u32) -> SpreadsheetModelOperation {
        SpreadsheetModelOperation::DeleteRows {
            sheet_name: "Grid".to_string(),
            row,
            count,
        }
    }

    fn insert_rows(row: u32, count: u32) -> SpreadsheetModelOperation {
        SpreadsheetModelOperation::InsertRows {
            sheet_name: "Grid".to_string(),
            row,
            count,
        }
    }

    fn insert_cols(col: u32, count: u32) -> SpreadsheetModelOperation {
        SpreadsheetModelOperation::InsertCols {
            sheet_name: "Grid".to_string(),
            col,
            count,
        }
    }

    #[test]
    fn undo_of_delete_cancels_instead_of_replaying_the_inverse() {
        // Replaying the undo as its inverse (a plain InsertRows) would leave
        // originals 2..=3 with no mapping — inverse(2) = None — and drop
        // their styles. Cancellation restores the identity map.
        let package = vec!["Grid".to_string()];
        let batches = vec![
            batch_at(1, vec![delete_rows(2, 2)]),
            undo_batch(2, 1, vec![insert_rows(2, 2)]),
        ];
        let tracked = replay_sheet_tracking(&package, &batches).unwrap();
        assert!(
            tracked[0].maps.rows.is_identity(),
            "canceled delete+undo must leave the map identical to never-deleted: {:?}",
            tracked[0].maps.rows
        );
    }

    #[test]
    fn canceled_delete_leaves_interleaved_ops_applied() {
        // delete rows -> insert elsewhere (both axes) -> undo the delete:
        // the cancellation must remove exactly the delete, keeping the
        // interleaved same-axis insert and the col insert.
        let package = vec!["Grid".to_string()];
        let batches = vec![
            batch_at(1, vec![delete_rows(5, 1)]),
            batch_at(2, vec![insert_rows(2, 1), insert_cols(3, 1)]),
            undo_batch(3, 1, vec![insert_rows(5, 1)]),
        ];
        let tracked = replay_sheet_tracking(&package, &batches).unwrap();
        // Rows: only the interleaved insert at 2 remains.
        assert_eq!(tracked[0].maps.rows.forward(1), Some(1));
        assert_eq!(tracked[0].maps.rows.forward(2), Some(3));
        assert_eq!(
            tracked[0].maps.rows.forward(5),
            Some(6),
            "original row 5 survives the canceled delete"
        );
        // Cols: the insert before column 3 remains.
        assert_eq!(tracked[0].maps.cols.forward(3), Some(4));
    }

    #[test]
    fn redo_re_enables_the_canceled_batch_and_undo_of_redo_cancels_again() {
        let package = vec!["Grid".to_string()];
        let mut batches = vec![
            batch_at(1, vec![delete_rows(2, 1)]),
            undo_batch(2, 1, vec![insert_rows(2, 1)]),
            // Redo references the ORIGINAL batch (the app's redo stack
            // carries the original sequence through the undo).
            redo_batch(3, 1, vec![delete_rows(2, 1)]),
        ];
        let tracked = replay_sheet_tracking(&package, &batches).unwrap();
        assert_eq!(
            tracked[0].maps.rows.forward(2),
            None,
            "after redo the deleted band must be gone again"
        );
        assert_eq!(tracked[0].maps.rows.forward(3), Some(2));

        // Undoing the redo targets the REDO's sequence; the fold must
        // resolve it back to the root batch and disable it again.
        batches.push(undo_batch(4, 3, vec![insert_rows(2, 1)]));
        let tracked = replay_sheet_tracking(&package, &batches).unwrap();
        assert!(
            tracked[0].maps.rows.is_identity(),
            "undo of the redo must cancel the root delete again: {:?}",
            tracked[0].maps.rows
        );
    }

    #[test]
    fn skipped_batches_still_teach_reminted_sheet_ids_by_name() {
        // Undoing a sheet delete mints a new DuckDB id for the restored
        // sheet; the canceled pair is skipped, but the undo batch's post
        // state must still teach the replay the new id so later ops that
        // reference it resolve to the ORIGINAL package sheet.
        let package = vec!["Grid".to_string()];
        let batches = vec![
            batch_at(
                1,
                vec![SpreadsheetModelOperation::DeleteSheet {
                    name: "Grid".to_string(),
                }],
            ),
            SpreadsheetLedgerBatch {
                post_sheets: vec![("reminted_id".to_string(), "Grid".to_string())],
                ..undo_batch(
                    2,
                    1,
                    vec![SpreadsheetModelOperation::AddSheet {
                        name: "Grid".to_string(),
                        index: Some(0),
                    }],
                )
            },
            batch_at(
                3,
                vec![SpreadsheetModelOperation::InsertRows {
                    sheet_name: "reminted_id".to_string(),
                    row: 1,
                    count: 1,
                }],
            ),
        ];
        let tracked = replay_sheet_tracking(&package, &batches).unwrap();
        assert_eq!(tracked.len(), 1);
        assert_eq!(
            tracked[0].origin,
            Some(0),
            "the restored sheet must keep its original package part"
        );
        assert_eq!(tracked[0].id.as_deref(), Some("reminted_id"));
        assert_eq!(tracked[0].maps.rows.forward(1), Some(2));
    }

    // ── Workbook wiring helpers ────────────────────────────────────

    #[test]
    fn sheet_element_rewrite_preserves_unknown_attributes() {
        let attrs = vec![
            ("name".to_string(), "Old".to_string()),
            ("sheetId".to_string(), "2".to_string()),
            ("state".to_string(), "hidden".to_string()),
            ("r:id".to_string(), "rId2".to_string()),
        ];
        assert_eq!(
            serialize_sheet_element(&attrs, "New & Improved"),
            r#"<sheet name="New &amp; Improved" sheetId="2" state="hidden" r:id="rId2"/>"#
        );
    }

    #[test]
    fn replace_sheets_block_keeps_open_tag_and_surroundings() {
        let workbook = r#"<workbook><bookViews/><sheets><sheet name="A" sheetId="1" r:id="rId1"/></sheets><calcPr/></workbook>"#;
        let replaced =
            replace_sheets_block(workbook, r#"<sheet name="B" sheetId="1" r:id="rId1"/>"#).unwrap();
        assert_eq!(
            replaced,
            r#"<workbook><bookViews/><sheets><sheet name="B" sheetId="1" r:id="rId1"/></sheets><calcPr/></workbook>"#
        );
    }

    #[test]
    fn structural_name_sync_preserves_opaque_definitions_and_scope_metadata() {
        let xml = concat!(
            r#"<workbook xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>"#,
            r#"<sheet name="Rows" sheetId="1" r:id="rId1"/><sheet name="Other" sheetId="2" r:id="rId2"/>"#,
            r#"</sheets><definedNames>"#,
            r#"<definedName name="Total" comment="keep">Rows!$A$1:$A$3</definedName>"#,
            r#"<definedName localSheetId="1" hidden="1" name="Total">Rows!$B$3</definedName>"#,
            r#"<definedName name="_xlnm.Print_Area" localSheetId="0">Rows!$A$1:$A$3</definedName>"#,
            r#"<definedName name="Dynamic">OFFSET(Rows!$A$3,0,0)</definedName>"#,
            r#"<definedName name="External">'[1]Rows'!$A$3</definedName>"#,
            r#"<definedName name="Unrelated">Other!$A$3</definedName></definedNames></workbook>"#
        );
        let names = [
            ("Total", None, "Rows!$A$1:$A$2"),
            ("Total", Some("Other"), "#REF!"),
            ("_xlnm.Print_Area", Some("Rows"), "ignored"),
            ("Dynamic", None, "ignored"),
            ("External", None, "ignored"),
            ("Unrelated", None, "ignored"),
        ]
        .map(|(name, scope, formula)| SpreadsheetNamedRange {
            name: name.into(),
            scope_sheet_name: scope.map(str::to_owned),
            sheet_name: "Rows".into(),
            hidden: false,
            range_ref: formula.into(),
        });
        let warning = |subject: &str| KeptAnchorWarning {
            sheet: "Rows".into(),
            anchor: KeptAnchor::DefinedName,
            subject: subject.into(),
        };
        let mut warnings = vec![
            warning("Total"),
            warning("_xlnm.Print_Area"),
            warning("Dynamic"),
        ];
        let result =
            sync_structural_names(xml, &names, &HashSet::from(["rows".into()]), &mut warnings)
                .unwrap();
        assert_eq!(
            result,
            xml.replacen("Rows!$A$1:$A$3", "Rows!$A$1:$A$2", 1)
                .replace("Rows!$B$3", "#REF!")
        );
        assert_eq!(warnings, [warning("_xlnm.Print_Area"), warning("Dynamic")]);
    }

    #[test]
    fn defined_names_remap_local_sheet_ids_and_drop_deleted_scopes() {
        let workbook = concat!(
            r#"<workbook><sheets>"#,
            r#"<sheet name="A" sheetId="1" r:id="rId1"/>"#,
            r#"<sheet name="B" sheetId="2" r:id="rId2"/>"#,
            r#"</sheets><definedNames>"#,
            r#"<definedName name="Global">B!$A$1</definedName>"#,
            r#"<definedName name="ScopedA" localSheetId="0">A!$B$2</definedName>"#,
            r#"<definedName name="ScopedB" localSheetId="1" hidden="1">B!$C$3</definedName>"#,
            r#"</definedNames><calcPr/></workbook>"#,
        );
        // Sheet 0 deleted; sheet 1 moves to index 0.
        let mapping = HashMap::from([(1usize, 0usize)]);
        let remapped = remap_defined_names(workbook, &mapping).unwrap();
        assert!(
            remapped.contains(r#"<definedName name="Global">B!$A$1</definedName>"#),
            "workbook-global names survive verbatim: {remapped}"
        );
        assert!(
            !remapped.contains("ScopedA"),
            "a name scoped to a deleted sheet must be dropped: {remapped}"
        );
        assert!(
            remapped.contains(
                r#"<definedName name="ScopedB" localSheetId="0" hidden="1">B!$C$3</definedName>"#
            ),
            "a surviving scoped name must carry the remapped index: {remapped}"
        );

        // Dropping the only name removes the now-empty container.
        let only_scoped = r#"<workbook><definedNames><definedName name="X" localSheetId="0">A!$A$1</definedName></definedNames><calcPr/></workbook>"#;
        assert_eq!(
            remap_defined_names(only_scoped, &HashMap::new()).unwrap(),
            r#"<workbook><calcPr/></workbook>"#,
            "an emptied definedNames container must be removed"
        );

        // A workbook without defined names passes through untouched.
        let plain = r#"<workbook><sheets/></workbook>"#;
        assert_eq!(remap_defined_names(plain, &mapping).unwrap(), plain);
    }

    #[test]
    fn added_sheets_get_the_model_names_scoped_to_them() {
        let named =
            |name: &str, range_ref: &str, scope: Option<&str>, hidden| SpreadsheetNamedRange {
                name: name.to_string(),
                range_ref: range_ref.to_string(),
                sheet_name: String::new(),
                scope_sheet_name: scope.map(str::to_string),
                hidden,
            };
        let names = [
            named("Rev", "Data!$A$1", None, false),
            named("Local", "Data!$A$1", Some("Calc"), false),
            named("Local", "'R&D'!$A$1", Some("Calc 2"), false),
            named(
                "_xlnm._FilterDatabase",
                "'Calc 2'!$A$1:$A$2",
                Some("Calc 2"),
                true,
            ),
        ];
        let added = [(2, "Calc 2")];
        let workbook = concat!(
            r#"<workbook><sheets/><definedNames>"#,
            r#"<definedName name="Rev">Data!$A$1</definedName>"#,
            r#"</definedNames><calcPr/></workbook>"#,
        );
        assert_eq!(
            add_scoped_defined_names(workbook, &names, &added).unwrap(),
            concat!(
                r#"<workbook><sheets/><definedNames>"#,
                r#"<definedName name="Rev">Data!$A$1</definedName>"#,
                r#"<definedName name="Local" localSheetId="2">&apos;R&amp;D&apos;!$A$1</definedName>"#,
                r#"<definedName name="_xlnm._FilterDatabase" localSheetId="2" hidden="1">"#,
                r#"&apos;Calc 2&apos;!$A$1:$A$2</definedName>"#,
                r#"</definedNames><calcPr/></workbook>"#,
            )
        );
        // The remap removed an emptied container: a new one goes where
        // the schema puts it, before calcPr.
        let emptied = r#"<workbook><sheets/><externalReferences/><calcPr/></workbook>"#;
        assert_eq!(
            add_scoped_defined_names(emptied, &names[..3], &added).unwrap(),
            concat!(
                r#"<workbook><sheets/><externalReferences/><definedNames>"#,
                r#"<definedName name="Local" localSheetId="2">&apos;R&amp;D&apos;!$A$1</definedName>"#,
                r#"</definedNames><calcPr/></workbook>"#,
            )
        );
        // No added sheet has a name: nothing changes.
        assert_eq!(
            add_scoped_defined_names(emptied, &names[..2], &added).unwrap(),
            emptied
        );
    }

    #[test]
    fn part_rels_name_derives_the_sibling_rels_part() {
        assert_eq!(
            part_rels_name("xl/worksheets/sheet2.xml").as_deref(),
            Some("xl/worksheets/_rels/sheet2.xml.rels")
        );
        assert_eq!(part_rels_name("noslash"), None);
    }

    #[test]
    fn row_height_conversion_matches_ironcalc_factor() {
        // Engine pixels are 2x Excel points (IronCalc ROW_HEIGHT_FACTOR).
        assert_eq!(excel_row_height_from_px(56.0), 28.0);
        assert_eq!(excel_row_height_from_px(29.0), 14.5);
    }

    /// A chart is the chart path's when the importer recorded its origin
    /// and the model handles its id (a live row, or a deletion); a chart
    /// recorded without an origin, or one the model no longer handles, is
    /// left for the anchor checks to name.
    #[test]
    fn chart_ownership_comes_from_what_the_model_holds() {
        let origin = |index: usize| SpreadsheetImportedChartOrigin {
            chart_part: format!("xl/charts/chart{index}.xml"),
            drawing_part: "xl/drawings/drawing1.xml".to_string(),
            relationship_id: format!("rId{index}"),
        };
        let recorded = [Some(origin(1)), Some(origin(2)), None, Some(origin(4))];
        let handled: HashSet<String> = (0..3)
            .map(|index| imported_chart_id("model", index))
            .collect();
        assert_eq!(
            handled_chart_origins("model", recorded, |id| handled.contains(id)),
            [origin(1), origin(2)]
        );
    }
}

#[cfg(test)]
mod calc_pr_order_controls {
    use super::*;
    #[test]
    fn missing_calc_pr_uses_first_actual_successor() {
        for children in [
            "<sheets/>",
            "<sheets/><pivotCaches/>",
            "<sheets/><oleSize ref=\"A1:B3\"/><pivotCaches/>",
            "<sheets/><customWorkbookViews/><extLst/>",
            "<sheets/><extLst/>",
        ] {
            let input = format!("<workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">{children}</workbook>");
            let output = set_full_calc_on_load(&input);
            assert_eq!(output.replace("<calcPr fullCalcOnLoad=\"1\"/>", ""), input);
            let calc = qualified::root_child(&output, "calcPr").unwrap().unwrap();
            for successor in WORKBOOK_CHILDREN_AFTER_DEFINED_NAMES.iter().skip(1) {
                if let Some(found) = qualified::root_child(&output, successor).unwrap() {
                    assert!(calc.open.start < found.open.start, "{output}");
                }
            }
        }
        let input = "<s:workbook xmlns:s=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"><s:sheets/><s:extLst/></s:workbook>";
        assert_eq!(
            set_full_calc_on_load(input),
            input.replace("<s:extLst", "<s:calcPr fullCalcOnLoad=\"1\"/><s:extLst")
        );
    }
}
