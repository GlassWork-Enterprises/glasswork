use serde::{Deserialize, Serialize};

use crate::security::sandbox::{FileOperation, SandboxedFs};
use crate::sheet_core::a1::column_label_one_based;
use crate::spreadsheet::render::display::format_display_value;

/// The corner of the first sheet a transcript preview card shows: four
/// columns keep a typical value ("$254,880") whole at the card's width.
const PREVIEW_ROWS: usize = 8;
const PREVIEW_COLUMNS: usize = 4;
const PANEL_ROWS: usize = 100;
const PANEL_COLUMNS: usize = 26;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkbenchSpreadsheetPreviewRequest {
    pub path: String,
    /// Absent for a transcript thumbnail. The output panel selects a sheet.
    pub sheet_index: Option<usize>,
}

#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WorkbenchSpreadsheetPreview {
    pub sheet_name: String,
    pub sheet_names: Vec<String>,
    pub truncated: bool,
    /// One-based sheet row and column of `rows[0][0]`.
    pub start_row: usize,
    pub start_column: usize,
    /// Display text with number formats applied, as the Workbench grid
    /// shows it after the import a click starts.
    pub rows: Vec<Vec<String>>,
}

/// The top-left cells of a workbook sheet, for a thumbnail or the output panel.
/// Reads through the Workbench import parser with a row limit, so the card
/// and the opened grid agree; nothing is imported or stored.
#[tauri::command]
pub async fn workbench_spreadsheet_preview(
    request: WorkbenchSpreadsheetPreviewRequest,
) -> Result<WorkbenchSpreadsheetPreview, String> {
    tauri::async_runtime::spawn_blocking(move || preview(&request.path, request.sheet_index))
        .await
        .map_err(|error| format!("Spreadsheet preview worker failed: {error}"))?
}

fn preview(path: &str, sheet_index: Option<usize>) -> Result<WorkbenchSpreadsheetPreview, String> {
    // A direct user view has no agent workspace allowlist, but the
    // credential blocklist still applies (as for image previews).
    let path = SandboxedFs::unrestricted().authorize(path, FileOperation::Read)?;
    let (row_limit, column_limit) = if sheet_index.is_some() {
        (PANEL_ROWS, PANEL_COLUMNS)
    } else {
        (PREVIEW_ROWS, PREVIEW_COLUMNS)
    };
    let model = if let Some(delimiter) = crate::artifact_import::spreadsheet_delimiter(&path) {
        use std::io::Read;
        // Stop after the displayed records, even for a multi-gigabyte CSV.
        // Bound oversized records too, without ever showing a split record.
        const MAX_BYTES: u64 = 2 * 1024 * 1024;
        let mut input = std::fs::File::open(&path)
            .map_err(|err| format!("Could not read spreadsheet preview: {err}"))?
            .take(MAX_BYTES + 1);
        let model = crate::artifact_import::parse_delimited_spreadsheet_import_model(
            &mut input,
            delimiter,
            Some(row_limit),
        )
        .ok_or_else(|| "Could not read delimited spreadsheet preview.".to_string())?;
        if input.limit() == 0 && !model.truncated {
            return Err("Open this large spreadsheet in Workbench to see its contents.".into());
        }
        model
    } else {
        crate::artifact_import::parse_spreadsheet_workbook_model_with_row_limit(
            &path.to_string_lossy(),
            Some(row_limit),
        )?
    };
    let sheet_names = model
        .sheets
        .iter()
        .map(|sheet| sheet.name.clone())
        .collect();
    let sheet = model
        .sheets
        .into_iter()
        .nth(sheet_index.unwrap_or_default())
        .ok_or_else(|| "The sheet is unavailable for preview.".to_string())?;
    let truncated = model.truncated
        || sheet.rows.len() > row_limit
        || sheet.rows.iter().any(|row| row.len() > column_limit);
    let start_row = sheet.start_row.unwrap_or(1);
    let start_column = sheet.start_column.unwrap_or(1);
    let rows = sheet
        .rows
        .iter()
        .take(row_limit)
        .enumerate()
        .map(|(row_offset, row)| {
            row.iter()
                .take(column_limit)
                .enumerate()
                .map(|(column_offset, value)| {
                    let cell = format!(
                        "{}{}",
                        column_label_one_based(start_column + column_offset),
                        start_row + row_offset
                    );
                    format_display_value(
                        value,
                        None,
                        sheet.number_formats.get(&cell).map(String::as_str),
                    )
                })
                .collect()
        })
        .collect();
    Ok(WorkbenchSpreadsheetPreview {
        sheet_name: sheet.name,
        sheet_names,
        truncated,
        start_row,
        start_column,
        rows,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_xlsxwriter::{Format, Workbook};

    #[test]
    fn previews_the_first_sheet_corner_with_number_formats_applied() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("model.xlsx");
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet().set_name("Returns").expect("name");
        sheet.write_string(1, 1, "Ticker").expect("header");
        sheet.write_string(1, 2, "Return").expect("header");
        sheet.write_string(2, 1, "AAPL").expect("ticker");
        sheet
            .write_number_with_format(2, 2, 0.1234, &Format::new().set_num_format("0.0%"))
            .expect("return");
        for row in 3..20 {
            sheet.write_number(row, 1, row as f64).expect("filler");
        }
        for column in 3..12 {
            sheet
                .write_number(2, column, column as f64)
                .expect("filler");
        }
        workbook.add_worksheet().set_name("Second").expect("name");
        workbook.save(&path).expect("save");

        let panel = preview(&path.to_string_lossy(), Some(0)).unwrap();
        assert_eq!(panel.sheet_names, ["Returns", "Second"]);
        assert_eq!(panel.rows.len(), 19);
        assert!(!panel.truncated);
        assert_eq!(
            preview(&path.to_string_lossy(), Some(1))
                .unwrap()
                .sheet_name,
            "Second"
        );
        assert!(preview(&path.to_string_lossy(), Some(2)).is_err());

        let preview = preview(&path.to_string_lossy(), None).expect("preview");

        assert_eq!(preview.sheet_name, "Returns");
        assert_eq!((preview.start_row, preview.start_column), (2, 2));
        assert_eq!(preview.rows.len(), PREVIEW_ROWS);
        assert!(preview.rows.iter().all(|row| row.len() <= PREVIEW_COLUMNS));
        assert_eq!(preview.rows[0][..2], ["Ticker", "Return"]);
        assert_eq!(preview.rows[1][..2], ["AAPL", "12.3%"]);
    }

    #[test]
    fn panel_reads_quoted_delimited_cells_and_reports_limits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sales.csv");
        let rows = "\"East, West\",12.30\n".repeat(PANEL_ROWS + 1);
        let oversized = "x".repeat(2 * 1024 * 1024 + 1);
        std::fs::write(&path, rows + &oversized).unwrap();
        let panel = preview(&path.to_string_lossy(), Some(0)).unwrap();
        assert_eq!(panel.rows.len(), PANEL_ROWS);
        assert_eq!(panel.rows[0], ["East, West", "12.30"]);
        assert!(panel.truncated);
        std::fs::write(&path, oversized).unwrap();
        assert!(preview(&path.to_string_lossy(), Some(0)).is_err());
    }

    #[test]
    fn refuses_files_that_are_not_workbooks() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("notes.txt");
        std::fs::write(&path, "not a workbook").expect("write");
        assert!(preview(&path.to_string_lossy(), None).is_err());
    }
}
