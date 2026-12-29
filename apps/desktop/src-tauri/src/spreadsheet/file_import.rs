//! Deep, runtime-neutral spreadsheet file import boundary.
//!
//! GlassWork UI and agent adapters both call this module. Format parsing,
//! bounded storage population, fidelity metadata, and cleanup stay behind one
//! operation instead of every host reconstructing an import pipeline.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Map, Value};

use super::operation::SpreadsheetOperationContext;
use super::ops::SheetVisibility;
use crate::storage::spreadsheet_model::{
    self, SpreadsheetModelCreated, SpreadsheetModelSourceInput, SpreadsheetModelStreamCell,
    SpreadsheetModelStreamInput, SpreadsheetModelStreamSheet,
};

#[cfg(test)]
#[path = "import_parity_tests.rs"]
mod import_parity_tests;

#[cfg(test)]
#[path = "real_file_tests.rs"]
mod real_file_tests;

#[derive(Debug)]
pub(crate) struct SpreadsheetFileImportRequest<'a> {
    pub model_root: &'a Path,
    pub path: &'a Path,
    pub project_id: Option<String>,
    pub session_id: Option<String>,
    pub title: String,
}

/// Compatibility callers still supply display-only rows. Capture source
/// cell scalars before creating the model, before any calculation/edit
/// can change their type, and retain them in the immutable import event for
/// exact replay. Existing legacy histories are never reinterpreted at export
/// time. The caller calls this under its own operation context: the pass
/// re-streams the source file, so it must be cancellable and must not hide
/// inside the storage constructor.
pub fn capture_legacy_formula_caches(
    input: &mut spreadsheet_model::SpreadsheetModelCreateInput,
    context: &SpreadsheetOperationContext,
) -> Result<(), String> {
    use spreadsheet_model::{CELL_VALUE_TYPES_METADATA_KEY, FORMULA_CACHE_VALUES_METADATA_KEY};
    if input
        .imported_metadata
        .contains_key(FORMULA_CACHE_VALUES_METADATA_KEY)
    {
        return Ok(());
    }
    let Some(path) = input
        .source_path
        .as_deref()
        .map(Path::new)
        .filter(|path| path.is_file())
    else {
        return Ok(());
    };
    if !path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "xlsx" | "xlsm"))
    {
        return Ok(());
    }
    let plan = super::plan_xlsx_stream(path, context)?;
    let sheet_names = plan.sheet_names().collect::<Vec<_>>();
    let mut caches: BTreeMap<String, BTreeMap<String, Value>> = BTreeMap::new();
    // The source's kind travels with each value: a cached "#DIV/0!" is an
    // error only because the cell said t="e", never because of its spelling.
    let mut kinds: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    super::stream_xlsx_cells(path, &plan, context, &mut |cell| {
        let Some(value) = cell.value_json.as_ref() else {
            return Ok(());
        };
        let name = sheet_names[cell.sheet_index];
        let Some(sheet) = input.sheets.iter().find(|sheet| sheet.name == name) else {
            return Ok(());
        };
        let reference = format!(
            "{}{}",
            crate::sheet_core::a1::column_label_one_based(cell.column),
            cell.row
        );
        if sheet.formulas.get(&reference).map(String::as_str) != cell.formula.as_deref() {
            return Ok(());
        }
        let display = cell
            .row
            .checked_sub(sheet.start_row.unwrap_or(1).max(1))
            .zip(
                cell.column
                    .checked_sub(sheet.start_column.unwrap_or(1).max(1)),
            )
            .and_then(|(row, col)| sheet.rows.get(row).and_then(|row| row.get(col)))
            .map(String::as_str)
            .unwrap_or("");
        // Compare under the SOURCE type, not by guessing the type of a
        // display string. This also matches numeric 8.0/8e0 rendered as 8.
        let matches_source = match value {
            Value::Number(number) => display.parse::<f64>().ok() == number.as_f64(),
            Value::Bool(boolean) => {
                display.eq_ignore_ascii_case(if *boolean { "true" } else { "false" })
            }
            Value::String(text) => display == text,
            _ => false,
        };
        if matches_source {
            if let Some(kind) = cell.value_type.as_ref() {
                kinds
                    .entry(name.to_string())
                    .or_default()
                    .insert(reference.clone(), kind.clone());
            }
            caches
                .entry(name.to_string())
                .or_default()
                .insert(reference, value.clone());
        }
        Ok(())
    })?;
    if !caches.is_empty() {
        input.imported_metadata.insert(
            FORMULA_CACHE_VALUES_METADATA_KEY.into(),
            serde_json::to_string(&caches).map_err(|error| error.to_string())?,
        );
    }
    if !kinds.is_empty() {
        input.imported_metadata.insert(
            CELL_VALUE_TYPES_METADATA_KEY.into(),
            serde_json::to_string(&kinds).map_err(|error| error.to_string())?,
        );
    }
    Ok(())
}

/// Import formats with a bounded parser directly into the workbook store.
/// `None` means the format (or a legacy GlassWork provenance workbook) must
/// use the compatibility parser; it never means a partial import succeeded.
pub(crate) fn import_spreadsheet_file_streaming(
    request: SpreadsheetFileImportRequest<'_>,
    context: &SpreadsheetOperationContext,
) -> Result<Option<SpreadsheetModelCreated>, String> {
    let format = request
        .path
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    match format.as_str() {
        "xlsx" | "xlsm" => import_xlsx(request, &format, context),
        "csv" | "tsv" => import_delimited(request, &format, context).map(Some),
        _ => Ok(None),
    }
}

fn import_xlsx(
    request: SpreadsheetFileImportRequest<'_>,
    format: &str,
    context: &SpreadsheetOperationContext,
) -> Result<Option<SpreadsheetModelCreated>, String> {
    let mut plan = super::plan_xlsx_stream(request.path, context)?;
    let manifest = super::xlsx_manifest::read_xlsx_manifest(request.path)
        .map_err(|error| format!("Could not read GlassWork spreadsheet manifest: {error}"))?;
    if plan.has_glasswork_metadata_sheets() {
        if manifest.is_none() {
            return Ok(None);
        }
        // Our own exports carry the authoritative manifest. The hidden
        // compatibility sheets duplicate it and are not user worksheets.
        plan.remove_glasswork_metadata_sheets();
    }
    let mut imported_metadata = manifest
        .as_ref()
        .map(parse_manifest_metadata)
        .unwrap_or_default();
    if let Some(manifest) = &manifest {
        spreadsheet_model::store_source_cells(&mut imported_metadata, manifest)
            .map_err(|error| format!("Could not retain source citations: {error}"))?;
    }
    imported_metadata.insert(
        super::date_system::METADATA_KEY.into(),
        plan.date_system.flag().into(),
    );
    spreadsheet_model::store_workbook_features(&mut imported_metadata, &plan.workbook_features)
        .map_err(|error| format!("Could not retain workbook features: {error}"))?;
    // Sheet visibility rides the same metadata carrier as the workbook
    // features: the importer is the only writer, the sheets table is the
    // owner of record, and an absent key means every sheet is visible.
    let visibility: BTreeMap<String, SheetVisibility> =
        plan.sheet_visibilities().into_iter().collect();
    spreadsheet_model::store_sheet_visibility(&mut imported_metadata, &visibility)
        .map_err(|error| format!("Could not retain sheet visibility: {error}"))?;
    // Typed fidelity warnings ride the same carrier: a skipped native
    // chart (or any future fidelity loss) is a durable, inspectable fact
    // about the model — never console-only.
    spreadsheet_model::store_import_warnings(&mut imported_metadata, &plan.import_warnings)
        .map_err(|error| format!("Could not retain import warnings: {error}"))?;
    let input = SpreadsheetModelStreamInput {
        project_id: request.project_id,
        session_id: request.session_id,
        title: request.title,
        source_path: Some(request.path.to_string_lossy().into_owned()),
        format: format.to_string(),
        sheets: plan
            .sheet_names()
            .map(|name| SpreadsheetModelStreamSheet {
                name: name.to_string(),
                start_row: 1,
                start_column: 1,
            })
            .collect(),
        sources: manifest
            .as_ref()
            .map(parse_manifest_sources)
            .unwrap_or_default(),
        imported_metadata,
    };
    spreadsheet_model::create_model_streaming(request.model_root, input, context, |sink| {
        super::stream_xlsx_cells(request.path, &plan, context, &mut |cell| {
            sink(cell).map_err(|error| error.to_string())
        })
        .map_err(std::io::Error::other)?;
        Ok(())
    })
    .map(Some)
    .map_err(|error| error.to_string())
}

/// Reject known unsupported encodings before creating any model or staging
/// database. A BOM is evidence of encoding; absence is not a license to guess.
fn validate_delimited_encoding(path: &Path) -> Result<(), String> {
    use std::io::Read;
    let mut prefix = Vec::with_capacity(4);
    std::fs::File::open(path)
        .and_then(|file| file.take(4).read_to_end(&mut prefix))
        .map_err(|error| format!("Could not read spreadsheet text: {error}"))?;
    if prefix.starts_with(&[0xff, 0xfe])
        || prefix.starts_with(&[0xfe, 0xff])
        || prefix.starts_with(&[0x00, 0x00, 0xfe, 0xff])
    {
        return Err("This CSV or TSV uses UTF-16 or UTF-32 text. Save a copy as UTF-8 CSV or TSV and import that copy. The original file was not changed.".to_string());
    }
    Ok(())
}

fn import_delimited(
    request: SpreadsheetFileImportRequest<'_>,
    format: &str,
    context: &SpreadsheetOperationContext,
) -> Result<SpreadsheetModelCreated, String> {
    validate_delimited_encoding(request.path)?;
    let is_tsv = format == "tsv";
    let sheet_name = request
        .path
        .file_stem()
        .and_then(|value| value.to_str())
        .filter(|value| !value.trim().is_empty())
        .unwrap_or("Sheet1")
        .to_string();
    let date_columns = scan_date_columns(request.path, is_tsv, context)?;
    let mut imported_metadata = BTreeMap::new();
    if !date_columns.unclear.is_empty() {
        let warning = super::ops::SpreadsheetImportWarning::UnclearTextDates {
            sheet: sheet_name.clone(),
            columns: date_columns
                .unclear
                .iter()
                .map(|column| crate::sheet_core::a1::column_label_one_based(column + 1))
                .collect(),
        };
        spreadsheet_model::store_import_warnings(&mut imported_metadata, &[warning])
            .map_err(|error| format!("Could not retain import warnings: {error}"))?;
    }
    let input = SpreadsheetModelStreamInput {
        project_id: request.project_id,
        session_id: request.session_id,
        title: request.title,
        source_path: Some(request.path.to_string_lossy().into_owned()),
        format: format.to_string(),
        sheets: vec![SpreadsheetModelStreamSheet {
            name: sheet_name,
            start_row: 1,
            start_column: 1,
        }],
        sources: Vec::new(),
        imported_metadata,
    };
    spreadsheet_model::create_model_streaming(request.model_root, input, context, |sink| {
        let mut reader = delimited_reader(request.path, is_tsv)?;
        for (row_index, record) in reader.records().enumerate() {
            let record = record?;
            for (column_index, value) in record.iter().enumerate() {
                if let Some(date) = date_columns.cell(column_index, value) {
                    // The file's own text stays the displayed text, so
                    // saving as CSV writes back what was read.
                    sink(SpreadsheetModelStreamCell {
                        sheet_index: 0,
                        row: row_index + 1,
                        column: column_index + 1,
                        display_value: Some(value.to_string()),
                        value_json: Some(date_value(date.serial)),
                        value_type: Some("n".to_string()),
                        formula: None,
                        number_format: Some(date.number_format),
                        style: None,
                    })?;
                    continue;
                }
                let number_format = decimal_number_format(value);
                if value.is_empty() && number_format.is_none() {
                    continue;
                }
                let value_json = (!value.is_empty())
                    .then(|| crate::storage::spreadsheet_grid::value_from_legacy_display(value));
                let value_type = value_json.as_ref().map(|value| {
                    crate::storage::spreadsheet_grid::value_type_of_json(value).to_string()
                });
                sink(SpreadsheetModelStreamCell {
                    sheet_index: 0,
                    row: row_index + 1,
                    column: column_index + 1,
                    display_value: (!value.is_empty()).then(|| value.to_string()),
                    value_json,
                    value_type,
                    formula: None,
                    number_format,
                    style: None,
                })?;
            }
        }
        Ok(())
    })
    .map_err(|error| error.to_string())
}

/// A whole day is stored as `46364`, not `46364.0`, as XLSX files hold it.
fn date_value(serial: f64) -> Value {
    if serial.fract() == 0.0 {
        Value::from(serial as i64)
    } else {
        Value::from(serial)
    }
}

fn delimited_reader(path: &Path, is_tsv: bool) -> csv::Result<csv::Reader<std::fs::File>> {
    csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .delimiter(if is_tsv { b'\t' } else { b',' })
        .from_path(path)
}

/// Whether a column holds dates depends on all of its cells, so the file is
/// read once for that before any cell is stored.
fn scan_date_columns(
    path: &Path,
    is_tsv: bool,
    context: &SpreadsheetOperationContext,
) -> Result<super::text_dates::DateColumns, String> {
    let mut scan = super::text_dates::DateColumnScan::default();
    let mut reader = delimited_reader(path, is_tsv).map_err(|error| error.to_string())?;
    let mut record = csv::StringRecord::new();
    let mut row = 0_usize;
    while reader
        .read_record(&mut record)
        .map_err(|error| error.to_string())?
    {
        if row.is_multiple_of(4_096) {
            context.checkpoint().map_err(|error| error.to_string())?;
        }
        for (column, value) in record.iter().enumerate() {
            scan.add(column, value);
        }
        row += 1;
    }
    Ok(scan.finish())
}

fn decimal_number_format(value: &str) -> Option<String> {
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

fn parse_manifest_sources(manifest: &Value) -> Vec<SpreadsheetModelSourceInput> {
    manifest
        .get("sources")
        .and_then(Value::as_array)
        .map(|sources| {
            sources
                .iter()
                .filter_map(|source| {
                    let object = source.as_object()?;
                    let source_id = manifest_string(object, "id")
                        .or_else(|| manifest_string(object, "sourceId"));
                    let title = manifest_string(object, "title")
                        .or_else(|| source_id.clone())
                        .unwrap_or_else(|| "Imported source".to_string());
                    Some(SpreadsheetModelSourceInput {
                        source_id,
                        title,
                        uri: manifest_string(object, "uri"),
                        source_type: manifest_string(object, "source_type")
                            .or_else(|| manifest_string(object, "sourceType")),
                        anchor: None,
                        excerpt: manifest_string(object, "excerpt"),
                        retrieved_at: manifest_string(object, "retrieved_at")
                            .or_else(|| manifest_string(object, "retrievedAt")),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn manifest_string(object: &Map<String, Value>, key: &str) -> Option<String> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    use rusqlite::Connection;
    use rust_xlsxwriter::{Format, Formula, Workbook};
    use tempfile::tempdir;

    use crate::storage::db::init_with_connection;

    #[test]
    fn incomplete_sheet_descriptors_refuse_before_model_storage() {
        for index in 0..3 {
            for case in ["missing_name", "empty_name", "missing_id", "empty_id"] {
                let directory = tempdir().unwrap();
                let source = directory.path().join("incomplete.xlsx");
                let mut workbook = Workbook::new();
                for name in ["First", "Second", "Third"] {
                    workbook
                        .add_worksheet()
                        .set_name(name)
                        .unwrap()
                        .write_string(0, 0, name)
                        .unwrap();
                }
                workbook.save(&source).unwrap();
                let context = SpreadsheetOperationContext::default();
                let valid = super::super::plan_xlsx_stream(&source, &context).unwrap();
                assert_eq!(valid.sheet_names().count(), 3);
                let xml = {
                    let mut package =
                        zip::ZipArchive::new(std::fs::File::open(&source).unwrap()).unwrap();
                    crate::ooxml::zip_text(&mut package, "xl/workbook.xml").unwrap()
                };
                let name = ["First", "Second", "Third"][index];
                let attr = if case.ends_with("name") {
                    format!("name=\"{name}\"")
                } else {
                    format!("r:id=\"rId{}\"", index + 1)
                };
                let replacement = if case.starts_with("empty") {
                    attr.split_once('=').unwrap().0.to_string() + "=\"\""
                } else {
                    String::new()
                };
                let incomplete = xml.replacen(&attr, &replacement, 1);
                assert_ne!(incomplete, xml);
                crate::ooxml::rewrite_zip_with_replacements(
                    &source,
                    &source,
                    BTreeMap::from([("xl/workbook.xml".into(), incomplete.into_bytes())]),
                )
                .unwrap();
                let original = std::fs::read(&source).unwrap();
                let models = directory.path().join("models");
                let error = import_spreadsheet_file_streaming(
                    SpreadsheetFileImportRequest {
                        model_root: &models,
                        path: &source,
                        project_id: None,
                        session_id: None,
                        title: "Incomplete sheet control".into(),
                    },
                    &context,
                )
                .unwrap_err();
                assert!(
                    error.contains("Workbook sheet is missing"),
                    "{case}: {error}"
                );
                assert!(!models.exists(), "rejected workbook created model storage");
                assert_eq!(std::fs::read(&source).unwrap(), original);
            }
        }
    }

    #[test]
    fn duplicate_relationships_refuse_before_model_storage_in_both_orders() {
        for external in [false, true] {
            for duplicate_first in [false, true] {
                let directory = tempdir().unwrap();
                let source = directory.path().join("ambiguous.xlsx");
                let mut workbook = Workbook::new();
                workbook
                    .add_worksheet()
                    .set_name("First")
                    .unwrap()
                    .write_number(0, 0, 100.0)
                    .unwrap();
                workbook
                    .add_worksheet()
                    .set_name("Second")
                    .unwrap()
                    .write_number(0, 0, 200.0)
                    .unwrap();
                workbook.save(&source).unwrap();
                let context = SpreadsheetOperationContext::default();
                super::super::plan_xlsx_stream(&source, &context)
                    .expect("valid control must plan successfully");
                let rels = {
                    let mut package =
                        zip::ZipArchive::new(std::fs::File::open(&source).unwrap()).unwrap();
                    crate::ooxml::zip_text(&mut package, "xl/_rels/workbook.xml.rels").unwrap()
                };
                let duplicate = if external {
                    r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="https://synthetic.invalid/never-fetched" TargetMode="External"/>"#
                } else {
                    r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet2.xml"/>"#
                };
                let ambiguous = if duplicate_first {
                    rels.replacen("<Relationship ", &format!("{duplicate}<Relationship "), 1)
                } else {
                    rels.replacen(
                        "</Relationships>",
                        &format!("{duplicate}</Relationships>"),
                        1,
                    )
                };
                assert_ne!(ambiguous, rels);
                crate::ooxml::rewrite_zip_with_replacements(
                    &source,
                    &source,
                    BTreeMap::from([("xl/_rels/workbook.xml.rels".into(), ambiguous.into_bytes())]),
                )
                .unwrap();
                let original = std::fs::read(&source).unwrap();
                let models = directory.path().join("models");
                let error = import_spreadsheet_file_streaming(
                    SpreadsheetFileImportRequest {
                        model_root: &models,
                        path: &source,
                        project_id: None,
                        session_id: None,
                        title: "Ambiguous relationship control".into(),
                    },
                    &context,
                )
                .unwrap_err();
                assert!(error.contains("duplicate relationship IDs"), "{error}");
                assert!(!models.exists(), "rejected package created model storage");
                assert_eq!(std::fs::read(&source).unwrap(), original);
            }
        }
    }

    #[test]
    fn unsupported_bom_encoding_refuses_before_creating_model_storage() {
        for bom in [
            &[0xff, 0xfe][..],
            &[0xfe, 0xff],
            &[0xff, 0xfe, 0, 0],
            &[0, 0, 0xfe, 0xff],
        ] {
            let directory = tempdir().unwrap();
            let source = directory.path().join("encoded.csv");
            let original = [bom, b"synthetic"].concat();
            std::fs::write(&source, &original).unwrap();
            let models = directory.path().join("models");
            let error = import_spreadsheet_file_streaming(
                SpreadsheetFileImportRequest {
                    model_root: &models,
                    path: &source,
                    project_id: None,
                    session_id: None,
                    title: "Encoding control".into(),
                },
                &SpreadsheetOperationContext::default(),
            )
            .unwrap_err();
            assert!(error.contains("Save a copy as UTF-8"), "{error}");
            assert!(!models.exists(), "refusal created model storage");
            assert_eq!(std::fs::read(&source).unwrap(), original);
        }
    }

    #[test]
    fn encoding_preflight_allows_utf8_bom_plain_and_short_files() {
        let directory = tempdir().unwrap();
        let source = directory.path().join("utf8.csv");
        for bytes in [&b""[..], b"a", b"ID,Name", b"\xef\xbb\xbfID,Name"] {
            std::fs::write(&source, bytes).unwrap();
            validate_delimited_encoding(&source).unwrap();
        }
    }

    /// Model creation is storage: it must not reach up into the ZIP parser
    /// and re-stream the whole source file with a default (uncancellable)
    /// context. The compatibility caller captures formula caches under its
    /// own operation context before creating the model.
    #[test]
    fn creating_a_model_does_not_reparse_its_source_package() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let directory = tempdir().unwrap();
        let source = directory.path().join("legacy.xlsx");
        let mut workbook = Workbook::new();
        workbook
            .add_worksheet()
            .set_name("Model")
            .unwrap()
            .write_formula(0, 0, Formula::new("=1+2").set_result("3"))
            .unwrap();
        workbook.save(&source).unwrap();
        let created = spreadsheet_model::create_model(
            &directory.path().join("models"),
            spreadsheet_model::SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Legacy".into(),
                source_path: Some(source.to_string_lossy().into_owned()),
                format: "xlsx".into(),
                sheets: vec![spreadsheet_model::SpreadsheetModelSheetInput {
                    name: "Model".into(),
                    rows: vec![vec!["3".into()]],
                    formulas: BTreeMap::from([("A1".into(), "=1+2".into())]),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap();
        let captured: bool = crate::storage::db::with_db(|conn| {
            Ok(conn.query_row(
                "SELECT json_extract(payload_json, ?2) IS NOT NULL
                 FROM spreadsheet_model_events
                 WHERE model_id = ?1 AND event_type = 'spreadsheet_model.imported'",
                rusqlite::params![
                    created.model_id,
                    format!(
                        "$.importedMetadata.\"{}\"",
                        spreadsheet_model::FORMULA_CACHE_VALUES_METADATA_KEY
                    )
                ],
                |row| row.get(0),
            )?)
        })
        .unwrap();
        assert!(!captured, "the storage constructor parsed the source file");
    }

    /// The capture re-streams the whole source file, so it runs under the
    /// caller's context: a cancelled import stops it.
    #[test]
    fn legacy_cache_capture_honours_the_callers_cancellation() {
        use crate::spreadsheet::operation::{
            SpreadsheetCancellationToken, SpreadsheetOperationLimits,
        };
        let directory = tempdir().unwrap();
        let source = directory.path().join("legacy.xlsx");
        let mut workbook = Workbook::new();
        workbook
            .add_worksheet()
            .set_name("Model")
            .unwrap()
            .write_formula(0, 0, Formula::new("=1+2").set_result("3"))
            .unwrap();
        workbook.save(&source).unwrap();
        let input = || spreadsheet_model::SpreadsheetModelCreateInput {
            project_id: None,
            session_id: None,
            title: "Legacy".into(),
            source_path: Some(source.to_string_lossy().into_owned()),
            format: "xlsx".into(),
            sheets: vec![spreadsheet_model::SpreadsheetModelSheetInput {
                name: "Model".into(),
                rows: vec![vec!["3".into()]],
                formulas: BTreeMap::from([("A1".into(), "=1+2".into())]),
                number_formats: BTreeMap::new(),
                start_row: Some(1),
                start_column: Some(1),
            }],
            sources: Vec::new(),
            imported_metadata: BTreeMap::new(),
        };
        let token = SpreadsheetCancellationToken::default();
        token.cancel();
        let cancelled =
            SpreadsheetOperationContext::new(token, SpreadsheetOperationLimits::default());
        let mut legacy = input();
        let error = capture_legacy_formula_caches(&mut legacy, &cancelled).unwrap_err();
        assert!(error.contains("cancelled"), "{error}");
        assert!(!legacy
            .imported_metadata
            .contains_key(spreadsheet_model::FORMULA_CACHE_VALUES_METADATA_KEY));
        let mut legacy = input();
        capture_legacy_formula_caches(&mut legacy, &SpreadsheetOperationContext::default())
            .unwrap();
        assert!(legacy
            .imported_metadata
            .contains_key(spreadsheet_model::FORMULA_CACHE_VALUES_METADATA_KEY));
    }

    #[test]
    fn legacy_capture_preserves_typed_constants_even_without_formulas() {
        let directory = tempdir().unwrap();
        let source = directory.path().join("identifiers.xlsx");
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet().set_name("Model").unwrap();
        sheet.write_string(0, 0, "00123").unwrap();
        sheet.write_string(0, 1, "123").unwrap();
        sheet.write_number(0, 2, 123.0).unwrap();
        workbook.save(&source).unwrap();
        let mut input = spreadsheet_model::SpreadsheetModelCreateInput {
            project_id: None,
            session_id: None,
            title: "Identifiers".into(),
            source_path: Some(source.to_string_lossy().into_owned()),
            format: "xlsx".into(),
            sheets: vec![spreadsheet_model::SpreadsheetModelSheetInput {
                name: "Model".into(),
                rows: vec![vec!["00123".into(), "123".into(), "123".into()]],
                formulas: BTreeMap::new(),
                number_formats: BTreeMap::new(),
                start_row: Some(1),
                start_column: Some(1),
            }],
            sources: Vec::new(),
            imported_metadata: BTreeMap::new(),
        };
        capture_legacy_formula_caches(&mut input, &SpreadsheetOperationContext::default()).unwrap();
        let captured: Value = serde_json::from_str(
            &input.imported_metadata[spreadsheet_model::FORMULA_CACHE_VALUES_METADATA_KEY],
        )
        .unwrap();
        assert_eq!(captured["Model"]["A1"], "00123");
        assert_eq!(captured["Model"]["B1"], "123");
        assert_eq!(captured["Model"]["C1"].as_f64(), Some(123.0));
    }

    /// A cached formula error keeps the source's `t="e"` through a rebuilt
    /// export, even when the engine cannot recalculate the formula and the
    /// import's cache is the only statement of its value.
    #[test]
    fn legacy_capture_keeps_the_source_kind_of_a_cached_formula_error() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let directory = tempdir().unwrap();
        let source = directory.path().join("errors.xlsx");
        let mut workbook = Workbook::new();
        workbook
            .add_worksheet()
            .set_name("Model")
            .unwrap()
            .write_formula(0, 0, Formula::new("=NOPE(1)").set_result("#DIV/0!"))
            .unwrap();
        workbook.save(&source).unwrap();
        let mut input = spreadsheet_model::SpreadsheetModelCreateInput {
            project_id: None,
            session_id: None,
            title: "Errors".into(),
            source_path: Some(source.to_string_lossy().into_owned()),
            format: "xlsx".into(),
            sheets: vec![spreadsheet_model::SpreadsheetModelSheetInput {
                name: "Model".into(),
                rows: vec![vec!["#DIV/0!".into()]],
                formulas: BTreeMap::from([("A1".into(), "=NOPE(1)".into())]),
                number_formats: BTreeMap::new(),
                start_row: Some(1),
                start_column: Some(1),
            }],
            sources: Vec::new(),
            imported_metadata: BTreeMap::new(),
        };
        capture_legacy_formula_caches(&mut input, &SpreadsheetOperationContext::default()).unwrap();
        // Without a retained package the export rebuilds from the model
        // instead of copying the source bytes verbatim.
        input.source_path = None;
        let created =
            spreadsheet_model::create_model(&directory.path().join("models"), input).unwrap();
        let output = directory.path().join("export.xlsx");
        crate::spreadsheet::export_model_xlsx(&created.model_id, None, &output, false).unwrap();
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&output).unwrap()).unwrap();
        let mut xml = String::new();
        std::io::Read::read_to_string(
            &mut archive.by_name("xl/worksheets/sheet1.xml").unwrap(),
            &mut xml,
        )
        .unwrap();
        assert!(
            xml.contains(r#"<c r="A1" t="e"><f>NOPE(1)</f><v>#DIV/0!</v></c>"#),
            "{xml}"
        );
    }

    #[test]
    fn decimal_scale_is_explicit_without_guessing_non_decimal_text() {
        assert_eq!(decimal_number_format("4.00").as_deref(), Some("0.00"));
        assert_eq!(decimal_number_format("-3.7").as_deref(), Some("0.0"));
        assert_eq!(decimal_number_format(" 3.7"), None);
        assert_eq!(decimal_number_format("3."), None);
    }

    #[test]
    fn streaming_and_compatibility_importers_agree_on_implicit_cell_references() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let directory = tempdir().unwrap();
        let source = directory.path().join("implicit-cell-refs.xlsx");
        let mut workbook = Workbook::new();
        let percent = Format::new().set_num_format("0.0%");
        let sheet = workbook.add_worksheet();
        sheet.write_string(0, 0, "Revenue").unwrap();
        sheet
            .write_number_with_format(0, 1, 0.25, &percent)
            .unwrap();
        sheet.write_number(1, 0, 2).unwrap();
        sheet
            .write_formula(1, 1, Formula::new("=A2*2").set_result("4"))
            .unwrap();
        workbook.save(&source).unwrap();

        let mut archive = zip::ZipArchive::new(std::fs::File::open(&source).unwrap()).unwrap();
        let worksheet = crate::ooxml::zip_text(&mut archive, "xl/worksheets/sheet1.xml")
            .unwrap()
            .replace(" r=\"A1\"", "")
            .replace(" r=\"B1\"", "")
            .replace(" r=\"A2\"", "")
            .replace(" r=\"B2\"", "");
        drop(archive);
        crate::ooxml::rewrite_zip_with_replacements(
            &source,
            &source,
            BTreeMap::from([(
                "xl/worksheets/sheet1.xml".to_string(),
                worksheet.into_bytes(),
            )]),
        )
        .unwrap();

        let compatibility =
            crate::artifact_import::parse_spreadsheet_workbook_model(source.to_str().unwrap())
                .unwrap();
        let streamed = import_spreadsheet_file_streaming(
            SpreadsheetFileImportRequest {
                model_root: directory.path(),
                path: &source,
                project_id: None,
                session_id: None,
                title: "Implicit coordinates".to_string(),
            },
            &SpreadsheetOperationContext::default(),
        )
        .unwrap()
        .expect("xlsx uses the bounded importer");
        let projection = spreadsheet_model::project_model(&streamed.model_id, None).unwrap();

        assert_eq!(projection.sheets.len(), compatibility.sheets.len());
        assert_eq!(projection.sheets[0].name, compatibility.sheets[0].name);
        assert_eq!(projection.sheets[0].rows, compatibility.sheets[0].rows);
        assert_eq!(
            projection.sheets[0].formulas,
            compatibility.sheets[0].formulas
        );
        assert_eq!(
            projection.sheets[0].number_formats,
            compatibility.sheets[0].number_formats
        );
        spreadsheet_model::delete_model(&streamed.model_id).unwrap();
    }

    fn import_text(directory: &Path, name: &str, text: &str) -> String {
        let source = directory.join(name);
        std::fs::write(&source, text).unwrap();
        import_spreadsheet_file_streaming(
            SpreadsheetFileImportRequest {
                model_root: directory,
                path: &source,
                project_id: None,
                session_id: None,
                title: name.to_string(),
            },
            &SpreadsheetOperationContext::default(),
        )
        .unwrap()
        .expect("text files use the bounded importer")
        .model_id
    }

    /// A monthly total over a CSV's dates was 0, because every date came in
    /// as text.
    #[test]
    fn csv_dates_total_by_month_and_keep_their_text() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let directory = tempdir().unwrap();
        let model_id = import_text(
            directory.path(),
            "sales.csv",
            "Date,Shipped,Amount,Code\n\
             2026-11-30,\"Dec 2, 2026\",100,10-20-30\n\
             2026-12-01,\"Dec 3, 2026\",20,10-20-31\n\
             2026-12-31,\"Jan 4, 2027\",3,10-20-32\n",
        );
        let session = crate::spreadsheet::session::session_for(&model_id).unwrap();
        for (column, expected) in [("A", 23.0), ("B", 120.0)] {
            let total = session
                .lock()
                .engine
                .evaluate_scratch(
                    0,
                    &format!(
                        "=SUMIFS(C2:C4,{column}2:{column}4,\">=\"&DATE(2026,12,1),\
                         {column}2:{column}4,\"<\"&DATE(2027,1,1))"
                    ),
                )
                .unwrap();
            assert_eq!(total, crate::calc::CellScalar::Number(expected), "{column}");
        }
        let projection = spreadsheet_model::project_model(&model_id, None).unwrap();
        let sheet = &projection.sheets[0];
        assert_eq!(
            sheet.rows[1],
            ["2026-11-30", "Dec 2, 2026", "100", "10-20-30"]
        );
        assert_eq!(sheet.number_formats["A2"], "yyyy-mm-dd");
        assert_eq!(sheet.number_formats["B2"], "mmm d, yyyy");
        assert!(!sheet.number_formats.contains_key("A1"));
        assert!(!sheet.number_formats.contains_key("D2"));
        assert!(spreadsheet_model::model_import_warnings(&model_id)
            .unwrap()
            .is_empty());
        spreadsheet_model::delete_model(&model_id).unwrap();
    }

    #[test]
    fn unclear_csv_dates_stay_text_and_are_named() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let directory = tempdir().unwrap();
        let model_id = import_text(
            directory.path(),
            "unclear.tsv",
            "Item\tPaid\nA\t03/04/2026\nB\t05/06/2026\n",
        );
        let projection = spreadsheet_model::project_model(&model_id, None).unwrap();
        let sheet = &projection.sheets[0];
        assert_eq!(sheet.rows[1][1], "03/04/2026");
        assert!(sheet.number_formats.is_empty());
        assert_eq!(
            spreadsheet_model::model_import_warnings(&model_id).unwrap(),
            [
                crate::sheet_core::ops::SpreadsheetImportWarning::UnclearTextDates {
                    sheet: "unclear".into(),
                    columns: vec!["B".into()],
                }
            ]
        );
        spreadsheet_model::delete_model(&model_id).unwrap();
    }

    /// Hidden-sheet visibility is import fidelity, not decoration: the
    /// importer must retain the OOXML `state` attribute for every sheet,
    /// including `veryHidden`.
    ///
    /// The `veryHidden` fixture patches `workbook.xml` by hand rather than
    /// calling `set_very_hidden`, so `state` lands in a different
    /// attribute position than the writer emits — the parser must key off
    /// the attribute name, never its order.
    #[test]
    fn streaming_import_retains_hidden_and_very_hidden_sheet_visibility() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let directory = tempdir().unwrap();
        let source = directory.path().join("visibility.xlsx");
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
        workbook.save(&source).unwrap();

        let mut archive = zip::ZipArchive::new(std::fs::File::open(&source).unwrap()).unwrap();
        let mut workbook_xml = crate::ooxml::zip_text(&mut archive, "xl/workbook.xml").unwrap();
        drop(archive);
        let marker = r#"<sheet name="VeryHidden""#;
        let insert_at = workbook_xml
            .find(marker)
            .expect("fixture must contain the VeryHidden sheet")
            + marker.len();
        workbook_xml.insert_str(insert_at, r#" state="veryHidden""#);
        crate::ooxml::rewrite_zip_with_replacements(
            &source,
            &source,
            BTreeMap::from([("xl/workbook.xml".to_string(), workbook_xml.into_bytes())]),
        )
        .unwrap();

        let streamed = import_spreadsheet_file_streaming(
            SpreadsheetFileImportRequest {
                model_root: directory.path(),
                path: &source,
                project_id: None,
                session_id: None,
                title: "Visibility".to_string(),
            },
            &SpreadsheetOperationContext::default(),
        )
        .unwrap()
        .expect("xlsx uses the bounded importer");

        let visibility = spreadsheet_model::query_model(
            &streamed.model_id,
            "SELECT name, visibility FROM sheets ORDER BY sheet_index",
            10,
        )
        .unwrap();
        let states: Vec<(String, String)> = visibility
            .rows
            .iter()
            .map(|row| {
                (
                    row[0].as_str().unwrap().to_string(),
                    row[1].as_str().unwrap().to_string(),
                )
            })
            .collect();
        assert_eq!(
            states,
            vec![
                ("Visible".to_string(), "visible".to_string()),
                ("Hidden".to_string(), "hidden".to_string()),
                ("VeryHidden".to_string(), "veryHidden".to_string()),
            ],
            "sheet visibility must be retained verbatim from the package"
        );
        spreadsheet_model::delete_model(&streamed.model_id).unwrap();
    }
}
