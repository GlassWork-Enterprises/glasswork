//! Host policy for moving a captured document table into an XLSX artifact.
//!
//! Format recognition and anchors stay in GlassPDF/GlassDocx. This layer owns
//! the save dialog and the reversible, versioned host export.

use crate::artifact_export::{ArtifactModeExportRequest, ArtifactModeExportResponse};
use crate::glass_tabular::{TableCandidate, TableSnapshot};
use crate::storage::spreadsheet_model::{SpreadsheetExportCell, SpreadsheetExportRow};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;
use tauri::AppHandle;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentTableListRequest {
    pub path: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentTableListResponse {
    pub source_hash: String,
    pub tables: Vec<TableCandidate>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentTableExportRequest {
    pub path: String,
    pub table_id: String,
    pub expected_source_hash: String,
    pub insert: Option<TableInsertion>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TableInsertion {
    Row(usize),
    Column(usize),
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentTableExportResponse {
    pub export: ArtifactModeExportResponse,
    pub table: TableCandidate,
    pub source_hash: String,
}

#[tauri::command]
pub async fn document_table_list(
    request: DocumentTableListRequest,
) -> Result<DocumentTableListResponse, String> {
    tauri::async_runtime::spawn_blocking(move || table_candidates(&request.path))
        .await
        .map_err(|error| format!("Document table discovery worker failed: {error}"))?
}

#[tauri::command]
pub async fn document_table_export(
    app: AppHandle,
    request: DocumentTableExportRequest,
) -> Result<DocumentTableExportResponse, String> {
    let source_path = request.path.clone();
    let table_id = request.table_id.clone();
    let expected_source_hash = request.expected_source_hash.clone();
    let mut snapshot = tauri::async_runtime::spawn_blocking(move || {
        capture_selected_table(&source_path, &table_id, &expected_source_hash)
    })
    .await
    .map_err(|error| format!("Document table capture worker failed: {error}"))??;
    let table = snapshot.candidate.clone();
    if let Some(insert) = request.insert {
        insert_blank(&mut snapshot, insert)?;
    }
    let source_hash = snapshot.source_hash.clone();
    let export =
        crate::artifact_export::export(app, spreadsheet_export_request(&request.path, snapshot))
            .await?;
    if export.status == "exported" {
        let path = export
            .path
            .as_deref()
            .ok_or_else(|| "Table export completed without a local XLSX path.".to_string())?;
        verify_xlsx_export(path)?;
    }
    Ok(DocumentTableExportResponse {
        export,
        table,
        source_hash,
    })
}

// Move destination indices only. The captured anchors still point to
// the original PDF cells, and the blank cells have no source provenance.
fn insert_blank(snapshot: &mut TableSnapshot, insert: TableInsertion) -> Result<(), String> {
    let (rows, at) = match insert {
        TableInsertion::Row(i) => (true, i),
        TableInsertion::Column(i) => (false, i),
    };
    let count = if rows {
        &mut snapshot.candidate.row_count
    } else {
        &mut snapshot.candidate.column_count
    };
    if at > *count {
        return Err("The insertion is outside this table.".into());
    }
    *count += 1;
    for cell in &mut snapshot.cells {
        let index = if rows {
            &mut cell.row_index
        } else {
            &mut cell.column_index
        };
        if *index >= at {
            *index += 1;
        }
    }
    Ok(())
}

fn verify_xlsx_export(path: &str) -> Result<(), String> {
    let file = std::fs::File::open(path)
        .map_err(|error| format!("Could not verify XLSX export: {error}"))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|error| format!("Exported file is not a readable XLSX package: {error}"))?;
    for required_part in [
        "[Content_Types].xml",
        "xl/workbook.xml",
        "xl/worksheets/sheet1.xml",
    ] {
        archive
            .by_name(required_part)
            .map_err(|_| format!("Exported XLSX is missing required part {required_part}."))?;
    }
    Ok(())
}

fn table_candidates(path: &str) -> Result<DocumentTableListResponse, String> {
    match extension(path)?.as_str() {
        "pdf" => {
            let (tables, revision) =
                crate::glass_pdf::discover_tables(path, &crate::glass_pdf::hooks_for(None))?;
            Ok(DocumentTableListResponse {
                source_hash: revision.content_hash,
                tables,
            })
        }
        "docx" | "docm" => {
            let document = read_docx(path)?;
            Ok(DocumentTableListResponse {
                source_hash: document.revision().content_hash.clone(),
                tables: document.table_candidates(),
            })
        }
        extension => Err(format!(
            "Table capture does not support .{extension} files."
        )),
    }
}

// The snapshot owns the captured cells and their source identity. Validate
// that identity before opening a save dialog or writing any output, never
// against a separate pre-read of the file.
fn capture_selected_table(
    path: &str,
    table_id: &str,
    expected_source_hash: &str,
) -> Result<TableSnapshot, String> {
    if expected_source_hash.len() != 64
        || !expected_source_hash
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(
            "A valid source revision is required. Reopen Extract table and select the table again."
                .to_string(),
        );
    }
    let snapshot = capture_table(path, table_id)?;
    if snapshot.source_hash != expected_source_hash {
        return Err("The source document changed after its tables were listed. Reopen Extract table and select the table again; nothing was exported.".to_string());
    }
    Ok(snapshot)
}

fn capture_table(path: &str, table_id: &str) -> Result<TableSnapshot, String> {
    match extension(path)?.as_str() {
        "pdf" => Ok(crate::glass_pdf::capture_table(path, table_id)?),
        "docx" | "docm" => read_docx(path)?.capture_table(table_id),
        extension => Err(format!(
            "Table capture does not support .{extension} files."
        )),
    }
}

fn read_docx(path: &str) -> Result<crate::glass_docx::DocxDocument, String> {
    let path = Path::new(path.trim());
    if !path.is_file() {
        return Err(format!("Document file does not exist: {}", path.display()));
    }
    let bytes =
        std::fs::read(path).map_err(|error| format!("Could not read DOCX source: {error}"))?;
    crate::glass_docx::DocxDocument::open(bytes)
}

fn extension(path: &str) -> Result<String, String> {
    Path::new(path.trim())
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_lowercase())
        .ok_or_else(|| "Document file must have a supported extension.".to_string())
}

fn spreadsheet_export_request(
    source_path: &str,
    snapshot: TableSnapshot,
) -> ArtifactModeExportRequest {
    let candidate = snapshot.candidate;
    let column_count = candidate.column_count.max(1);
    let mut matrix = vec![vec![String::new(); column_count]; candidate.row_count];
    let mut provenance = vec![vec![String::new(); column_count]; candidate.row_count];
    for cell in snapshot.cells {
        if cell.row_index < matrix.len() && cell.column_index < column_count {
            matrix[cell.row_index][cell.column_index] = cell.text;
            provenance[cell.row_index][cell.column_index] = serde_json::to_string(&cell.anchor)
                .unwrap_or_else(|_| "Source document table cell".to_string());
        }
    }
    let columns = std::iter::once("Row".to_string())
        .chain((0..column_count).map(|index| format!("Column {}", index + 1)))
        .collect::<Vec<_>>();
    let rows = matrix
        .into_iter()
        .enumerate()
        .map(|(row_index, values)| SpreadsheetExportRow {
            // The generic XLSX writer's first column is a row label. Keep it
            // separate so every source table cell, including column one,
            // receives its own per-cell provenance in the metadata sheet.
            label: format!("Row {}", row_index + 1),
            cells: values
                .into_iter()
                .enumerate()
                .map(|(column_index, text)| {
                    let (value, number_format) = captured_cell_value(&text);
                    SpreadsheetExportCell {
                        value: Some(value),
                        formula: None,
                        number_format: Some(number_format),
                        comment: Some(candidate.extraction_note.clone()),
                        provenance_label: Some(provenance[row_index][column_index].clone()),
                    }
                })
                .collect(),
        })
        .collect();
    ArtifactModeExportRequest {
        kind: "spreadsheet".to_string(),
        title: format!("{} — {}", source_title(source_path), candidate.label),
        format: "xlsx".to_string(),
        export_id: None,
        model_id: None,
        snapshot_id: Some(snapshot.source_hash),
        source_path: Some(source_path.to_string()),
        sheet_name: Some("Captured table".to_string()),
        body_text: None,
        columns,
        rows,
        confirm_rebuild: false,
        save_in_place: false,
    }
}

/// Preserve source precision and units. Only unambiguous decimal notation is
/// promoted to a number; identifiers and unsupported notation remain exact text.
fn captured_cell_value(text: &str) -> (Value, String) {
    let as_text = || (Value::String(text.to_string()), "text".to_string());
    let trimmed = text.trim();
    let percent = trimmed.ends_with('%');
    let numeric = trimmed.strip_suffix('%').unwrap_or(trimmed);
    let unsigned = numeric.strip_prefix('-').unwrap_or(numeric);
    let mut parts = unsigned.split('.');
    let integer = parts.next().unwrap_or_default();
    let fraction = parts.next();
    if parts.next().is_some()
        || integer.is_empty()
        || fraction.is_some_and(|part| part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()))
    {
        return as_text();
    }
    let groups: Vec<_> = integer.split(',').collect();
    if groups
        .iter()
        .any(|part| part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()))
        || (groups.len() > 1
            && (groups[0].len() > 3 || groups[1..].iter().any(|part| part.len() != 3)))
    {
        return as_text();
    }
    let digits = groups.concat();
    if (digits.len() > 1 && digits.starts_with('0'))
        || digits.len() + fraction.map_or(0, str::len) > 15
    {
        return as_text();
    }
    let Ok(mut number) = numeric.replace(',', "").parse::<f64>() else {
        return as_text();
    };
    if !number.is_finite() || (number == 0.0 && numeric.starts_with('-')) {
        return as_text();
    }
    if percent {
        number /= 100.0;
    }
    let mut format = if groups.len() > 1 { "#,##0" } else { "0" }.to_string();
    if let Some(fraction) = fraction {
        format.push('.');
        format.extend(std::iter::repeat_n('0', fraction.len()));
    }
    if percent {
        format.push('%');
    }
    (serde_json::json!(number), format)
}

fn source_title(path: &str) -> String {
    Path::new(path)
        .file_stem()
        .and_then(|name| name.to_str())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or("Document table")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glass_tabular::{TableAnchor, TableCell, TableCellAnchor, TableSourceKind};

    #[test]
    fn capture_preserves_percent_precision_and_ambiguous_text() {
        for (source, value, format) in [
            ("37.5%", 0.375, "0.0%"),
            ("-0.1%", -0.001, "0.0%"),
            ("0.001%", 0.00001, "0.000%"),
            ("1,250", 1250.0, "#,##0"),
            ("12.3400", 12.34, "0.0000"),
        ] {
            let (actual, actual_format) = captured_cell_value(source);
            assert!((actual.as_f64().unwrap() - value).abs() < 1e-12);
            assert_eq!(actual_format, format);
        }
        for source in [
            "00123",
            "1234567890123456",
            "$12.50",
            "1,23",
            "1e3",
            "-0.0",
            "-0.0%",
            "+12",
            "YoY",
            "",
        ] {
            assert_eq!(
                captured_cell_value(source),
                (Value::String(source.into()), "text".into())
            );
        }
    }

    #[test]
    fn table_snapshot_becomes_a_data_first_xlsx_request() {
        let anchor = TableAnchor {
            source_kind: TableSourceKind::Docx,
            page_number: None,
            bbox: None,
            part: Some("word/document.xml".to_string()),
            table_ordinal: Some(2),
        };
        let snapshot = TableSnapshot {
            candidate: TableCandidate {
                id: "docx:word/document.xml:2".to_string(),
                source_kind: TableSourceKind::Docx,
                label: "Table 3".to_string(),
                anchor: anchor.clone(),
                row_count: 1,
                column_count: 2,
                confidence: 1.0,
                extraction_note: "Structural table".to_string(),
                preview: vec![],
            },
            source_hash: "abc".to_string(),
            cells: vec![
                TableCell {
                    row_index: 0,
                    column_index: 0,
                    text: "Name".to_string(),
                    row_span: 1,
                    column_span: 1,
                    anchor: TableCellAnchor {
                        table: anchor.clone(),
                        row_index: 0,
                        column_index: 0,
                        text: None,
                        paragraph_ids: None,
                    },
                },
                TableCell {
                    row_index: 0,
                    column_index: 1,
                    text: "Value".to_string(),
                    row_span: 1,
                    column_span: 1,
                    anchor: TableCellAnchor {
                        table: anchor,
                        row_index: 0,
                        column_index: 1,
                        text: None,
                        paragraph_ids: None,
                    },
                },
            ],
            diagnostics: vec![],
        };
        let mut expanded = snapshot.clone();
        insert_blank(&mut expanded, TableInsertion::Column(0)).unwrap();
        insert_blank(&mut expanded, TableInsertion::Row(0)).unwrap();
        assert_eq!(expanded.cells[0].anchor, snapshot.cells[0].anchor);
        assert_eq!(expanded.cells[0].column_index, 1);
        assert_eq!(expanded.cells[0].row_index, 1);
        assert!(insert_blank(&mut expanded, TableInsertion::Row(usize::MAX)).is_err());
        let request = spreadsheet_export_request("/tmp/report.docx", snapshot);
        assert_eq!(request.format, "xlsx");
        assert_eq!(
            request.columns,
            vec![
                "Row".to_string(),
                "Column 1".to_string(),
                "Column 2".to_string(),
            ]
        );
        assert_eq!(request.rows[0].label, "Row 1");
        assert_eq!(
            request.rows[0].cells[0].value,
            Some(Value::String("Name".to_string()))
        );
        assert_eq!(
            request.rows[0].cells[1].value,
            Some(Value::String("Value".to_string()))
        );
    }

    #[test]
    fn selected_docx_table_refuses_a_changed_source_and_accepts_fresh_discovery() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("source.docx");
        let original = include_bytes!("../../fixtures/docx/native-word/two-tables-roundtrip.docx");
        std::fs::write(&path, original).unwrap();
        let path = path.to_str().unwrap();
        let listed = table_candidates(path).unwrap();
        assert_eq!(listed.tables.len(), 2);
        let id = &listed.tables[0].id;
        let snapshot = capture_selected_table(path, id, &listed.source_hash).unwrap();
        assert_eq!(snapshot.candidate.row_count, 4);
        assert!(snapshot.cells.iter().any(|cell| cell.text == "Revenue"));
        // The ordinal still exists, but identifies a different source revision.
        std::fs::write(
            path,
            include_bytes!("../../fixtures/docx/native-word/table-column-insert.docx"),
        )
        .unwrap();
        let changed_bytes = std::fs::read(path).unwrap();
        let error = capture_selected_table(path, id, &listed.source_hash).unwrap_err();
        assert!(
            error.contains("changed after its tables were listed"),
            "{error}"
        );
        assert_eq!(std::fs::read(path).unwrap(), changed_bytes);
        let refreshed = table_candidates(path).unwrap();
        assert_ne!(refreshed.source_hash, listed.source_hash);
        assert!(
            capture_selected_table(path, &refreshed.tables[0].id, &refreshed.source_hash).is_ok()
        );
        assert_eq!(
            std::fs::read_dir(temp.path()).unwrap().count(),
            1,
            "refusal writes no artifacts"
        );
    }

    #[test]
    fn table_selection_requires_a_revision_and_uses_camel_case_wire_fields() {
        let error = capture_selected_table("missing.docx", "table", "").unwrap_err();
        assert!(error.contains("valid source revision"));
        assert!(
            serde_json::from_value::<DocumentTableExportRequest>(serde_json::json!({
                "path": "report.docx", "tableId": "table"
            }))
            .is_err()
        );
        let request: DocumentTableExportRequest = serde_json::from_value(serde_json::json!({
            "path": "report.docx", "tableId": "table", "expectedSourceHash": "a".repeat(64)
        }))
        .unwrap();
        assert_eq!(request.expected_source_hash, "a".repeat(64));
        let response = serde_json::to_value(DocumentTableListResponse {
            source_hash: "source".to_string(),
            tables: vec![],
        })
        .unwrap();
        assert_eq!(response["sourceHash"], "source");
        assert_eq!(response["tables"], serde_json::json!([]));
    }
}
