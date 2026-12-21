use super::office_support::{extension_lower, OfficeToolContext};
use super::spreadsheet_model_tools::calamine_data_to_json;
use super::tools::{Tool, ToolResult};
use super::types::ToolCategory;
use crate::ooxml::zip_text;
use crate::security::sandbox::{FileOperation, FileSandbox};
use async_trait::async_trait;
use calamine::{Data, Reader};
use parking_lot::Mutex;
use regex::Regex;
use std::path::Path;
use std::sync::Arc;

pub struct WorkbookInspectTool {
    context: OfficeToolContext,
}

impl WorkbookInspectTool {
    pub fn with_cwd(sandbox: Arc<Mutex<FileSandbox>>, cwd: Option<String>) -> Self {
        Self {
            context: OfficeToolContext::new(sandbox, cwd),
        }
    }
}

#[async_trait]
impl Tool for WorkbookInspectTool {
    fn name(&self) -> &str {
        "workbook_inspect"
    }

    fn description(&self) -> &str {
        "Inspect an Excel/ODS/CSV workbook with sheet dimensions, headers, formula counts, macros, tables, pivots, and package-preservation signals. If the path belongs to an active Workbench spreadsheet family, this returns the newest live modelId instead of inspecting a stale exported file."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Workbook path (.xlsx, .xlsm, .xls, .xlsb, .ods, .csv, .tsv)." },
                "maxRows": { "type": "integer", "description": "Rows to sample per sheet for headers/examples. Default 5." },
                "preferLiveModel": { "type": "boolean", "description": "Default true. Set false only when the user explicitly asks to inspect the last saved file on disk rather than the live GlassWork model." }
            },
            "required": ["path"]
        })
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Read
    }

    fn side_effects(&self) -> &str {
        "Read-only workbook inspection. No file mutations."
    }

    async fn execute(&self, input: serde_json::Value) -> ToolResult {
        let Some(raw_path) = input.get("path").and_then(|value| value.as_str()) else {
            return ToolResult::error("Missing 'path' parameter");
        };
        let max_rows = input
            .get("maxRows")
            .or_else(|| input.get("max_rows"))
            .and_then(|value| value.as_u64())
            .map(|value| value.clamp(1, 50) as usize)
            .unwrap_or(5);
        let path = self.context.resolve(raw_path);
        if let Err(error) = self.context.check(&path, FileOperation::Read) {
            return ToolResult::error(error);
        }
        let prefer_live_model = input
            .get("preferLiveModel")
            .or_else(|| input.get("prefer_live_model"))
            .and_then(|value| value.as_bool())
            .unwrap_or(true);
        if prefer_live_model {
            // Live-family only: an unchanged prior import (Reusable) does
            // not make a package-level inspection stale, so it proceeds.
            if let crate::agent::resources::SpreadsheetResolution::Live(live) =
                crate::agent::resources::resolve_spreadsheet_source(&path)
            {
                return ToolResult::error(format!(
                    "Refusing a potentially stale workbook inspection for '{}': the newest live \
                     Workbench spreadsheet version is '{}' (model {}, {} ledger batch(es) applied \
                     since import). Query that model with spreadsheet_model_query. Set \
                     preferLiveModel=false only if the user explicitly wants the last saved file \
                     on disk.",
                    path.display(),
                    live.source_path,
                    live.model_id,
                    live.applied_batches,
                ));
            }
        }

        match inspect_workbook(&path, max_rows) {
            Ok(value) => ToolResult::ok(value),
            Err(error) => ToolResult::error(error),
        }
    }
}

/// Per-sheet cap on the formula cells a file-level inspect returns whole.
/// `formulaCount` always reports the true total.
const FORMULA_CELLS_CAP: usize = 200;

pub(crate) fn inspect_workbook(path: &Path, max_rows: usize) -> Result<serde_json::Value, String> {
    // Calamine and the CSV reader nest the io::Error, so probe the open
    // first: a macOS privacy block then reads as one, not as a raw EPERM.
    std::fs::File::open(path).map_err(|error| {
        format!(
            "Failed to open workbook: {}",
            crate::utils::describe_read_error(&error)
        )
    })?;
    let ext = extension_lower(path);
    if matches!(ext.as_deref(), Some("csv" | "tsv")) {
        return inspect_delimited(path, ext.as_deref() == Some("tsv"), max_rows);
    }

    // One package inspection owns sheet resolution, the formula scan and
    // the feature-part counts; this tool only formats what it found.
    let integrity = matches!(ext.as_deref(), Some("xlsx" | "xlsm"))
        .then(|| crate::spreadsheet::package_integrity::inspect_workbook_integrity(path));
    let package = integrity.as_ref().and_then(|result| result.as_ref().ok());
    let mut workbook = crate::spreadsheet::open_calamine_workbook(path)
        .map_err(|error| format!("Failed to open workbook: {error}"))?;
    let mut sheets = Vec::new();
    for name in workbook.sheet_names().to_vec() {
        let range = workbook
            .worksheet_range(&name)
            .map_err(|error| format!("Failed to read sheet '{name}': {error}"))?;
        let mut rows = 0usize;
        let mut cols = 0usize;
        let mut non_empty = 0usize;
        let mut sample = Vec::new();
        for row in range.rows() {
            rows += 1;
            cols = cols.max(row.len());
            for cell in row {
                if !matches!(cell, Data::Empty) {
                    non_empty += 1;
                }
            }
            if sample.len() < max_rows {
                sample.push(
                    row.iter()
                        .map(calamine_data_to_json)
                        .collect::<Vec<serde_json::Value>>(),
                );
            }
        }
        let formula_info = package.and_then(|package| package.sheet_formulas().get(&name));
        // formulaCount stays the TRUE total; the cell list is capped — a
        // formula-dense workbook measured 3-6MB of formulaCells alone, the
        // largest unbounded read left after the bounded-results split. The
        // live-model path (query with the formula_audit template) is the
        // road to the full set.
        let formula_total = formula_info.map(|items| items.len()).unwrap_or(0);
        let formula_cells: Vec<serde_json::Value> = formula_info
            .map(|items| {
                items
                    .iter()
                    .take(FORMULA_CELLS_CAP)
                    .map(|(cell, formula)| serde_json::json!({"cell": cell, "formula": formula}))
                    .collect()
            })
            .unwrap_or_default();
        let mut sheet = serde_json::json!({
            "name": name,
            "rows": rows,
            "columns": cols,
            "nonEmptyCells": non_empty,
            "formulaCount": formula_total,
            "formulaCells": formula_cells,
            "sampleRows": sample,
        });
        if formula_total > FORMULA_CELLS_CAP {
            sheet["formulaCellsOmitted"] = serde_json::json!(formula_total - FORMULA_CELLS_CAP);
        }
        sheets.push(sheet);
    }

    use crate::spreadsheet::package_integrity::{
        PIVOT_CACHE_PARTS, PIVOT_TABLE_PARTS, TABLE_PARTS,
    };
    let parts = package.map(|package| package.part_names());
    let has_part = |test: &dyn Fn(&str) -> bool| {
        parts.is_some_and(|parts| parts.iter().any(|name| test(name)))
    };
    let count = |prefix: &str| package.map_or(0, |package| package.feature_part_count(prefix));
    Ok(serde_json::json!({
        "path": path.to_string_lossy(),
        "format": ext.unwrap_or_else(|| "unknown".to_string()),
        "hasMacros": package.is_some_and(|package| package.has_macros()),
        "hasStyles": has_part(&|name| name == "xl/styles.xml"),
        "hasTheme": has_part(&|name| name.starts_with("xl/theme/")),
        "sharedStringCount": package.map_or(0, |_| shared_string_count(path)),
        "tableCount": count(TABLE_PARTS),
        "pivotTableCount": count(PIVOT_TABLE_PARTS),
        "pivotCacheCount": count(PIVOT_CACHE_PARTS),
        "packageParts": parts.map_or(0, |parts| parts.len()),
        "integrity": match integrity {
            Some(Ok(integrity)) => integrity.summary(),
            Some(Err(error)) => serde_json::json!({"error": error}),
            None => serde_json::Value::Null,
        },
        "sheets": sheets,
    }))
}

/// `<si>` entries in the shared-string table; zero when it is absent.
fn shared_string_count(path: &Path) -> usize {
    let Ok(file) = std::fs::File::open(path) else {
        return 0;
    };
    let Ok(mut archive) = zip::ZipArchive::new(file) else {
        return 0;
    };
    zip_text(&mut archive, "xl/sharedStrings.xml")
        .ok()
        .and_then(|shared| {
            Regex::new(r"<si\b")
                .ok()
                .map(|regex| regex.find_iter(&shared).count())
        })
        .unwrap_or(0)
}

fn inspect_delimited(
    path: &Path,
    is_tsv: bool,
    max_rows: usize,
) -> Result<serde_json::Value, String> {
    let delimiter = if is_tsv { b'\t' } else { b',' };
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .from_path(path)
        .map_err(|error| format!("Failed to open delimited file: {error}"))?;
    let headers = reader
        .headers()
        .map_err(|error| format!("Failed to read headers: {error}"))?
        .iter()
        .map(str::to_string)
        .collect::<Vec<_>>();
    let mut rows = 0usize;
    let mut sample = Vec::new();
    for record in reader.records() {
        let record = record.map_err(|error| format!("Failed to read row: {error}"))?;
        rows += 1;
        if sample.len() < max_rows {
            sample.push(
                record
                    .iter()
                    .map(|cell| serde_json::Value::String(cell.to_string()))
                    .collect::<Vec<_>>(),
            );
        }
    }
    Ok(serde_json::json!({
        "path": path.to_string_lossy(),
        "format": if is_tsv { "tsv" } else { "csv" },
        "sheets": [{
            "name": path.file_stem().and_then(|value| value.to_str()).unwrap_or("Sheet1"),
            "rows": rows,
            "columns": headers.len(),
            "headers": headers,
            "sampleRows": sample
        }]
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// The per-sheet formula list and the package-integrity summary come
    /// from one package inspection, so they resolve sheets the same way —
    /// here a relationship whose attributes are in a different (valid)
    /// order than the writer's usual Id/Type/Target.
    #[test]
    fn sheet_formulas_and_integrity_agree_on_reordered_relationship_attributes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("reordered.xlsx");
        let mut workbook = rust_xlsxwriter::Workbook::new();
        workbook
            .add_worksheet()
            .set_name("Model")
            .unwrap()
            .write_formula(0, 0, "=1+2")
            .unwrap();
        workbook.save(&path).unwrap();
        let rels = {
            let mut archive = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
            zip_text(&mut archive, "xl/_rels/workbook.xml.rels").unwrap()
        };
        let target = rels.find("Target=\"worksheets/sheet1.xml\"").unwrap();
        let start = rels[..target].rfind("<Relationship").unwrap();
        let end = start + rels[start..].find("/>").unwrap() + 2;
        let element = &rels[start..end];
        let attribute = |name: &str| {
            let key = format!(" {name}=\"");
            let from = element.find(&key).unwrap() + key.len();
            element[from..from + element[from..].find('"').unwrap()].to_string()
        };
        let reordered = format!(
            "<Relationship Target=\"{}\" Type=\"{}\" Id=\"{}\"/>",
            attribute("Target"),
            attribute("Type"),
            attribute("Id")
        );
        crate::ooxml::rewrite_zip_with_replacements(
            &path,
            &path,
            BTreeMap::from([(
                "xl/_rels/workbook.xml.rels".into(),
                rels.replace(element, &reordered).into_bytes(),
            )]),
        )
        .unwrap();
        let inspected = inspect_workbook(&path, 5).unwrap();
        assert_eq!(inspected["integrity"]["formulaCount"], 1, "{inspected}");
        assert_eq!(inspected["sheets"][0]["name"], "Model", "{inspected}");
        assert_eq!(inspected["sheets"][0]["formulaCount"], 1, "{inspected}");
        assert_eq!(
            inspected["sheets"][0]["formulaCells"][0]["formula"], "1+2",
            "{inspected}"
        );
    }
}
