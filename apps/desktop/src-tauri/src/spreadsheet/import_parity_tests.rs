//! Real ZIP packages exercise both import paths against an explicit oracle.
use std::collections::BTreeMap;
use std::path::Path;

use rust_xlsxwriter::{Chart, ChartType, Format, Workbook};
use tempfile::tempdir;

use crate::artifact_import::{parse_spreadsheet_workbook_model, ImportedSpreadsheetModel};
use crate::spreadsheet::a1::column_label_one_based;
use crate::spreadsheet::operation::SpreadsheetOperationContext;
use crate::spreadsheet::{plan_xlsx_stream, stream_xlsx_cells};
use crate::storage::spreadsheet_model::SpreadsheetModelStreamCell;

fn replace_parts(path: &Path, parts: &[(&str, String)]) {
    crate::ooxml::rewrite_zip_with_replacements(
        path,
        path,
        parts
            .iter()
            .map(|(name, xml)| (name.to_string(), xml.as_bytes().to_vec()))
            .collect(),
    )
    .unwrap();
}

fn part(path: &Path, name: &str) -> String {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    crate::ooxml::zip_text(&mut archive, name).unwrap()
}

fn import_both(path: &Path) -> (ImportedSpreadsheetModel, Vec<SpreadsheetModelStreamCell>) {
    let context = SpreadsheetOperationContext::default();
    let plan = plan_xlsx_stream(path, &context).unwrap();
    let compatibility = parse_spreadsheet_workbook_model(path.to_str().unwrap()).unwrap();
    assert_eq!(
        plan.sheet_names().collect::<Vec<_>>(),
        compatibility
            .sheets
            .iter()
            .map(|sheet| sheet.name.as_str())
            .collect::<Vec<_>>()
    );
    let metadata =
        crate::spreadsheet::read_xlsx_import_metadata_with_progress(path, |_, _, _| Ok(()))
            .unwrap();
    assert_eq!(
        serde_json::to_value(&plan.workbook_features).unwrap(),
        serde_json::to_value(&metadata.workbook_features).unwrap()
    );
    let mut cells = Vec::new();
    stream_xlsx_cells(path, &plan, &context, &mut |cell| {
        cells.push(cell);
        Ok(())
    })
    .unwrap();
    for (sheet_index, sheet) in compatibility.sheets.iter().enumerate() {
        let streamed = cells
            .iter()
            .filter(|cell| cell.sheet_index == sheet_index)
            .collect::<Vec<_>>();
        let address = |cell: &&SpreadsheetModelStreamCell| {
            format!("{}{}", column_label_one_based(cell.column), cell.row)
        };
        let streamed_values = streamed
            .iter()
            .filter_map(|cell| {
                cell.display_value
                    .as_ref()
                    .map(|value| (address(cell), value.clone()))
            })
            .collect::<BTreeMap<_, _>>();
        let compatibility_values = sheet
            .rows
            .iter()
            .enumerate()
            .flat_map(|(row, cells)| {
                cells
                    .iter()
                    .enumerate()
                    .filter(|(_, value)| !value.is_empty())
                    .map(move |(column, value)| {
                        (
                            format!(
                                "{}{}",
                                column_label_one_based(column + sheet.start_column.unwrap_or(1)),
                                row + sheet.start_row.unwrap_or(1)
                            ),
                            value.clone(),
                        )
                    })
            })
            .collect::<BTreeMap<_, _>>();
        assert_eq!(
            streamed_values, compatibility_values,
            "values on {}",
            sheet.name
        );
        assert_eq!(
            streamed
                .iter()
                .filter_map(|cell| cell
                    .formula
                    .as_ref()
                    .map(|value| (address(cell), value.clone())))
                .collect::<BTreeMap<_, _>>(),
            sheet.formulas,
            "formulas on {}",
            sheet.name
        );
        assert_eq!(
            streamed
                .iter()
                .filter_map(|cell| cell
                    .number_format
                    .as_ref()
                    .map(|value| (address(cell), value.clone())))
                .collect::<BTreeMap<_, _>>(),
            sheet.number_formats,
            "formats on {}",
            sheet.name
        );
        assert_eq!(
            serde_json::to_value(
                streamed
                    .iter()
                    .filter_map(|cell| cell
                        .style
                        .as_ref()
                        .map(|value| (address(cell), value.clone())))
                    .collect::<BTreeMap<_, _>>()
            )
            .unwrap(),
            serde_json::to_value(&sheet.cell_styles).unwrap(),
            "styles on {}",
            sheet.name
        );
    }
    (compatibility, cells)
}

#[test]
fn importer_parity_theme_tint_native_chart_and_structure() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("theme-chart.xlsx");
    let mut workbook = Workbook::new();
    workbook.define_name("Revenue", "=Data!$B$1:$B$3").unwrap();
    let sheet = workbook.add_worksheet();
    sheet.set_name("Data").unwrap();
    sheet.set_freeze_panes(1, 1).unwrap();
    sheet.set_column_width(1, 18.0).unwrap();
    let format = Format::new()
        .set_background_color("#DAE3F3")
        .set_num_format("0.00");
    for row in 0..3 {
        sheet.write_string(row, 0, format!("Q{}", row + 1)).unwrap();
        sheet
            .write_number_with_format(row, 1, (row + 1) as f64 * 10.0, &format)
            .unwrap();
    }
    let mut chart = Chart::new(ChartType::Line);
    chart
        .add_series()
        .set_categories("Data!$A$1:$A$3")
        .set_values("Data!$B$1:$B$3");
    chart.title().set_name("Revenue trend");
    sheet.insert_chart(0, 3, &chart).unwrap();
    workbook.save(&path).unwrap();
    let styles = part(&path, "xl/styles.xml").replace(
        "rgb=\"FFDAE3F3\"",
        "theme=\"4\" tint=\"0.7999816888943144\"",
    );
    let theme = part(&path, "xl/theme/theme1.xml").replace("4F81BD", "4472C4");
    replace_parts(
        &path,
        &[("xl/styles.xml", styles), ("xl/theme/theme1.xml", theme)],
    );
    let (_, cells) = import_both(&path);
    assert_eq!(
        cells
            .iter()
            .find(|cell| cell.row == 1 && cell.column == 2)
            .unwrap()
            .style
            .as_ref()
            .unwrap()
            .fill_color
            .as_deref(),
        Some("#D9E2F3")
    );
    let features = plan_xlsx_stream(&path, &SpreadsheetOperationContext::default())
        .unwrap()
        .workbook_features;
    assert_eq!(features.charts.len(), 1);
    assert_eq!(
        features.charts[0].spec.title.as_deref(),
        Some("Revenue trend")
    );
    assert_eq!(features.charts[0].spec.series[0].values, "Data!$B$1:$B$3");
    assert_eq!(features.freeze_panes["Data"].frozen_rows, 1);
    assert_eq!(features.named_ranges[0].name, "Revenue");
    assert!(!features.column_widths["Data"].is_empty());
}

/// Native chart failures are fidelity facts, not log lines: an unreadable
/// chart part and an unsupported chart kind each become a typed
/// `SpreadsheetImportWarning`, and the warnings are retained in the
/// model's import metadata.
#[test]
fn importer_native_chart_failures_become_typed_warnings() {
    use crate::artifact_import::parse_spreadsheet_workbook_model;
    use crate::sheet_core::ops::{NativeChartOmission, SpreadsheetImportWarning};
    use crate::spreadsheet::{import_spreadsheet_file_streaming, SpreadsheetFileImportRequest};
    use crate::storage::db::init_with_connection;
    use crate::storage::spreadsheet_model::{import_warnings_from_metadata, model_import_warnings};

    fn workbook_with_chart(dir: &Path, name: &str) -> std::path::PathBuf {
        let path = dir.join(name);
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet();
        sheet.set_name("Data").unwrap();
        sheet.write_string(0, 0, "Q1").unwrap();
        sheet.write_number(0, 1, 10.0).unwrap();
        let mut chart = Chart::new(ChartType::Column);
        chart
            .add_series()
            .set_categories("Data!$A$1:$A$1")
            .set_values("Data!$B$1:$B$1");
        sheet.insert_chart(0, 3, &chart).unwrap();
        workbook.save(&path).unwrap();
        path
    }

    let directory = tempdir().unwrap();

    // Case 1: malformed chart XML — the native chart read fails outright.
    let broken = workbook_with_chart(directory.path(), "broken-chart.xlsx");
    replace_parts(
        &broken,
        &[("xl/charts/chart1.xml", "<c:chartSpace>".to_string())],
    );
    let plan = plan_xlsx_stream(&broken, &SpreadsheetOperationContext::default()).unwrap();
    assert_eq!(plan.import_warnings.len(), 1);
    match &plan.import_warnings[0] {
        SpreadsheetImportWarning::UnreadableNativeCharts { sheet, error } => {
            assert_eq!(sheet, "Data");
            assert!(!error.is_empty());
        }
        other => panic!("expected UnreadableNativeCharts, got {other:?}"),
    }
    let compatibility = parse_spreadsheet_workbook_model(broken.to_str().unwrap()).unwrap();
    assert_eq!(
        import_warnings_from_metadata(&compatibility.provenance_metadata),
        plan.import_warnings,
        "compatibility and streaming imports must type unreadable chart warnings alike"
    );

    // Case 2: well-formed but unsupported chart kind (stockChart is not modeled).
    let unsupported = workbook_with_chart(directory.path(), "unsupported-chart.xlsx");
    replace_parts(
        &unsupported,
        &[(
            "xl/charts/chart1.xml",
            "<c:chartSpace><c:chart><c:plotArea><c:stockChart/></c:plotArea></c:chart></c:chartSpace>"
                .to_string(),
        )],
    );
    let plan = plan_xlsx_stream(&unsupported, &SpreadsheetOperationContext::default()).unwrap();
    assert_eq!(plan.import_warnings.len(), 1);
    match &plan.import_warnings[0] {
        SpreadsheetImportWarning::UnsupportedNativeChart { sheet, chart_part } => {
            assert_eq!(sheet, "Data");
            assert_eq!(chart_part, "xl/charts/chart1.xml");
        }
        other => panic!("expected UnsupportedNativeChart, got {other:?}"),
    }
    let compatibility = parse_spreadsheet_workbook_model(unsupported.to_str().unwrap()).unwrap();
    assert_eq!(
        import_warnings_from_metadata(&compatibility.provenance_metadata),
        plan.import_warnings,
        "compatibility and streaming imports must type unsupported chart warnings alike"
    );

    // Case 3: a modeled plot beside one that is not. The chart imports, and
    // the warning names what it is drawn without.
    let simplified = workbook_with_chart(directory.path(), "simplified-chart.xlsx");
    replace_parts(
        &simplified,
        &[(
            "xl/charts/chart1.xml",
            r#"<c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart"><c:chart><c:plotArea><c:barChart><c:ser><c:val><c:numRef><c:f>Data!$B$1:$B$1</c:f></c:numRef></c:val><c:trendline/></c:ser></c:barChart><c:radarChart/></c:plotArea></c:chart></c:chartSpace>"#
                .to_string(),
        )],
    );
    let simplified_plan =
        plan_xlsx_stream(&simplified, &SpreadsheetOperationContext::default()).unwrap();
    assert_eq!(simplified_plan.workbook_features.charts.len(), 1);
    assert_eq!(
        simplified_plan.import_warnings,
        vec![SpreadsheetImportWarning::SimplifiedNativeChart {
            sheet: "Data".to_string(),
            chart_part: "xl/charts/chart1.xml".to_string(),
            omitted: vec![
                NativeChartOmission::PlotType {
                    element: "radarChart".to_string()
                },
                NativeChartOmission::Trendlines {},
            ],
        }]
    );
    let compatibility = parse_spreadsheet_workbook_model(simplified.to_str().unwrap()).unwrap();
    assert_eq!(
        import_warnings_from_metadata(&compatibility.provenance_metadata),
        simplified_plan.import_warnings,
        "compatibility and streaming imports must type simplified chart warnings alike"
    );

    // The warnings are retained in the model's import metadata, not just logged.
    let _ = init_with_connection(rusqlite::Connection::open_in_memory().unwrap());
    let created = import_spreadsheet_file_streaming(
        SpreadsheetFileImportRequest {
            model_root: directory.path(),
            path: &unsupported,
            project_id: None,
            session_id: None,
            title: "Warnings".to_string(),
        },
        &SpreadsheetOperationContext::default(),
    )
    .unwrap()
    .expect("xlsx uses the bounded importer");
    let stored = model_import_warnings(&created.model_id).unwrap();
    assert_eq!(stored, plan.import_warnings);
    assert_eq!(
        stored.len(),
        1,
        "warning projection must retain the typed chart loss"
    );
    // The bounded (non-fallback) path must preserve the unsupported part
    // across an unrelated edit, not merely report it at import time.
    let source_chart = part(&unsupported, "xl/charts/chart1.xml");
    crate::spreadsheet::apply_operations(
        &created.model_id,
        "test",
        vec![crate::sheet_core::ops::SpreadsheetModelOperation::SetCell {
            sheet: "Data".to_string(),
            cell: "A2".to_string(),
            value: Some(serde_json::json!("edited")),
            formula: None,
        }],
    )
    .unwrap();
    let exported = directory.path().join("unsupported-chart-edited.xlsx");
    crate::spreadsheet::export_model_xlsx(&created.model_id, None, &exported, false).unwrap();
    assert_eq!(part(&exported, "xl/charts/chart1.xml"), source_chart);
    let reopened = parse_spreadsheet_workbook_model(exported.to_str().unwrap()).unwrap();
    assert_eq!(reopened.sheets[0].rows[1][0], "edited");
    assert_eq!(reopened.sheets[0].rows[0][0], "Q1");
    assert_eq!(reopened.sheets[0].rows[0][1], "10");
    assert_eq!(
        import_warnings_from_metadata(&reopened.provenance_metadata),
        plan.import_warnings
    );
    crate::storage::spreadsheet_model::delete_model(&created.model_id).unwrap();
}

/// A legacy GlassWork workbook has internal metadata sheets but no custom
/// manifest, so the bounded importer deliberately yields to compatibility
/// parsing. That fallback must retain package fidelity metadata and the
/// untouched native chart package through a later surgery export.
#[test]
fn legacy_metadata_fallback_retains_visibility_warnings_and_chart_part() {
    use crate::sheet_core::ops::SpreadsheetModelOperation;
    use crate::spreadsheet::{
        apply_operations, export_model_xlsx, import_spreadsheet_file_streaming,
        SpreadsheetFileImportRequest,
    };
    use crate::storage::db::init_with_connection;
    use crate::storage::spreadsheet_model::{
        create_model, import_warnings_from_metadata, model_import_warnings, query_model,
        SpreadsheetModelCreateInput, SpreadsheetModelSheetInput,
    };
    use rusqlite::Connection;
    use serde_json::json;

    let _ = init_with_connection(Connection::open_in_memory().unwrap());
    let directory = tempdir().unwrap();
    let source = directory.path().join("legacy-metadata.xlsx");
    let mut workbook = Workbook::new();
    let data = workbook.add_worksheet();
    data.set_name("Data").unwrap();
    data.write_string(0, 0, "Q1").unwrap();
    data.write_number(0, 1, 10.0).unwrap();
    let mut chart = Chart::new(ChartType::Column);
    chart
        .add_series()
        .set_categories("Data!$A$1:$A$1")
        .set_values("Data!$B$1:$B$1");
    data.insert_chart(0, 3, &chart).unwrap();
    let hidden = workbook.add_worksheet();
    hidden.set_name("Hidden").unwrap();
    hidden.set_hidden(true);
    let very_hidden = workbook.add_worksheet();
    very_hidden.set_name("VeryHidden").unwrap();
    let legacy_metadata = workbook.add_worksheet();
    legacy_metadata
        .set_name("GlassWork Model Metadata")
        .unwrap();
    legacy_metadata.write_string(0, 0, "modelId").unwrap();
    legacy_metadata.write_string(0, 1, "legacy-model").unwrap();
    legacy_metadata.set_hidden(true);
    workbook.save(&source).unwrap();

    let workbook_xml = part(&source, "xl/workbook.xml");
    let marker = r#"<sheet name="VeryHidden""#;
    let insert_at = workbook_xml
        .find(marker)
        .expect("fixture must contain VeryHidden")
        + marker.len();
    let mut workbook_xml = workbook_xml;
    workbook_xml.insert_str(insert_at, r#" state="veryHidden""#);
    replace_parts(
        &source,
        &[
            ("xl/workbook.xml", workbook_xml),
            (
                "xl/charts/chart1.xml",
                "<c:chartSpace><c:chart><c:plotArea><c:stockChart/></c:plotArea></c:chart></c:chartSpace>"
                    .to_string(),
            ),
        ],
    );
    let source_chart = part(&source, "xl/charts/chart1.xml");

    assert!(
        import_spreadsheet_file_streaming(
            SpreadsheetFileImportRequest {
                model_root: directory.path(),
                path: &source,
                project_id: None,
                session_id: None,
                title: "Legacy metadata".to_string(),
            },
            &SpreadsheetOperationContext::default(),
        )
        .unwrap()
        .is_none(),
        "a manifestless workbook with legacy metadata must use compatibility parsing"
    );

    let imported = parse_spreadsheet_workbook_model(source.to_str().unwrap()).unwrap();
    assert_eq!(imported.sheets.len(), 3);
    assert!(imported.sheets[1].rows.is_empty());
    assert!(imported.sheets[2].rows.is_empty());
    assert_eq!(
        imported
            .provenance_metadata
            .get("modelId")
            .map(String::as_str),
        Some("legacy-model")
    );
    let compatibility_warnings = import_warnings_from_metadata(&imported.provenance_metadata);
    let streaming_plan =
        plan_xlsx_stream(&source, &SpreadsheetOperationContext::default()).unwrap();
    // The same findings, after the reason the workbook took this importer.
    let fallback = crate::spreadsheet::ops::SpreadsheetImportWarning::CompatibilityImport {
        reason:
            crate::spreadsheet::ops::CompatibilityImportReason::GlassWorkSheetsWithoutManifest {},
    };
    assert_eq!(
        compatibility_warnings,
        [vec![fallback], streaming_plan.import_warnings.clone()].concat()
    );
    let source_metadata =
        crate::spreadsheet::read_xlsx_import_metadata_with_progress(&source, |_, _, _| Ok(()))
            .unwrap();

    let created = create_model(
        directory.path(),
        SpreadsheetModelCreateInput {
            project_id: None,
            session_id: None,
            title: "Legacy metadata".to_string(),
            source_path: Some(source.to_string_lossy().into_owned()),
            format: "xlsx".to_string(),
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
    assert_eq!(
        model_import_warnings(&created.model_id).unwrap(),
        compatibility_warnings,
        "compatibility imports must project the same typed warnings from the ledger"
    );
    let visibility = query_model(
        &created.model_id,
        "SELECT name, visibility FROM sheets ORDER BY sheet_index",
        10,
    )
    .unwrap();
    assert_eq!(
        visibility.rows,
        vec![
            vec![json!("Data"), json!("visible")],
            vec![json!("Hidden"), json!("hidden")],
            vec![json!("VeryHidden"), json!("veryHidden")],
        ]
    );

    apply_operations(
        &created.model_id,
        "test",
        vec![SpreadsheetModelOperation::SetCell {
            sheet: "Data".to_string(),
            cell: "A2".to_string(),
            value: Some(json!("unrelated edit")),
            formula: None,
        }],
    )
    .unwrap();
    let exported = directory.path().join("legacy-edited.xlsx");
    export_model_xlsx(&created.model_id, None, &exported, false).unwrap();
    assert_eq!(
        part(&exported, "xl/charts/chart1.xml"),
        source_chart,
        "an unrelated cell edit must leave the retained unsupported chart part byte-identical"
    );

    let reopened = parse_spreadsheet_workbook_model(exported.to_str().unwrap()).unwrap();
    assert_eq!(
        reopened
            .sheets
            .iter()
            .map(|sheet| (sheet.name.as_str(), sheet.rows.is_empty()))
            .collect::<Vec<_>>(),
        vec![("Data", false), ("Hidden", true), ("VeryHidden", true)]
    );
    // The export wrote a manifest, so the saved workbook is no longer one
    // the streaming importer declines: the findings stay, the reason goes.
    assert_eq!(
        import_warnings_from_metadata(&reopened.provenance_metadata),
        streaming_plan.import_warnings
    );
    let reopened_metadata =
        crate::spreadsheet::read_xlsx_import_metadata_with_progress(&exported, |_, _, _| Ok(()))
            .unwrap();
    assert_eq!(
        reopened_metadata.sheet_visibility,
        source_metadata.sheet_visibility
    );
    crate::storage::spreadsheet_model::delete_model(&created.model_id).unwrap();
}

#[test]
fn importer_parity_sparse_styled_empty_shared_array_formulas_and_scalar_types() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("sparse-features.xlsx");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet();
    sheet
        .write_number_with_format(
            0,
            0,
            1.0,
            &Format::new().set_num_format("yyyy-mm-dd").set_bold(),
        )
        .unwrap();
    workbook.add_worksheet().set_name("Empty").unwrap();
    workbook.save(&path).unwrap();
    replace_parts(&path, &[("xl/worksheets/sheet1.xml", r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>
      <row r="3"><c r="C3"><v>2</v></c><c><f t="shared" ref="D3:D4" si="4">C3*2</f><v>4</v></c><c r="F3" t="b"><v>1</v></c><c r="G3" t="e"><v>#DIV/0!</v></c></row>
      <row><c r="C4"><v>3</v></c><c><f t="shared" si="4"/><v>6</v></c><c r="F4" s="1"><v>45000</v></c></row>
      <row r="6"><c r="C6"><f t="array" ref="C6:C7">TRANSPOSE(C3:D3)</f><v>2</v></c><c r="D6" t="inlineStr"><is><r><t>Rich </t></r><r><t>text</t></r><rPh sb="0" eb="4"><t>phonetic</t></rPh></is></c></row>
      <row><c r="C7"><v>4</v></c></row><row r="12"><c r="H12" s="1"/></row>
    </sheetData></worksheet>"#.to_string())]);
    let (compatibility, cells) = import_both(&path);
    assert_eq!(compatibility.sheets.len(), 2);
    assert!(compatibility.sheets[0].cell_styles.contains_key("H12"));
    assert_eq!(compatibility.sheets[0].formulas["D4"], "=C4*2");
    assert_eq!(compatibility.sheets[0].formulas["C6"], "=TRANSPOSE(C3:D3)");
    assert_eq!(
        cells
            .iter()
            .find(|cell| cell.row == 6 && cell.column == 4)
            .unwrap()
            .display_value
            .as_deref(),
        Some("Rich text")
    );
}

#[test]
fn importer_parity_shared_rich_strings_iso_dates_and_error_tokens() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("strings-and-scalars.xlsx");
    let mut workbook = Workbook::new();
    workbook
        .add_worksheet()
        .write_string(0, 0, "placeholder")
        .unwrap();
    workbook.add_worksheet().set_name("Only text").unwrap();
    workbook.add_worksheet().write_number(2, 2, 7.0).unwrap();
    workbook.save(&path).unwrap();
    replace_parts(&path, &[
        ("xl/sharedStrings.xml", r#"<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="1" uniqueCount="1"><si><r><t>North &amp; </t></r><r><t>South</t></r><rPh sb="0" eb="5"><t>pronunciation</t></rPh></si></sst>"#.to_string()),
        ("xl/worksheets/sheet1.xml", r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1">
          <c r="A1" t="s"><v>0</v></c><c r="B1" t="inlineStr"><is><t><![CDATA[Inline & <literal>]]></t></is></c>
          <c r="C1" t="d"><v>2026-09-17T12:30:00</v></c><c r="D1" t="b"><v>0</v></c><c r="E1" t="e"><v>#N/A</v></c>
        </row></sheetData></worksheet>"#.to_string()),
        ("xl/worksheets/sheet2.xml", r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t><![CDATA[Only text]]></t></is></c></row></sheetData></worksheet>"#.to_string()),
        ("xl/worksheets/sheet3.xml", r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Mixed <![CDATA[<text>]]></t></is></c></row><row r="3"><c r="C3"><v>7</v></c></row></sheetData></worksheet>"#.to_string()),
    ]);
    let (_, cells) = import_both(&path);
    assert_eq!(
        cells
            .iter()
            .filter(|cell| cell.sheet_index == 0)
            .map(|cell| cell.display_value.as_deref().unwrap())
            .collect::<Vec<_>>(),
        [
            "North & South",
            "Inline & <literal>",
            "2026-09-17T12:30:00",
            "FALSE",
            "#N/A"
        ]
    );
}

#[test]
fn importer_parity_references_in_formulas_strings_and_names() {
    // quick-xml reports `&amp;` or `&quot;` as an event of its own between
    // the text around it; every reader joins it back into the formula,
    // string or defined name it belongs to.
    let directory = tempdir().unwrap();
    let path = directory.path().join("references.xlsx");
    let mut workbook = Workbook::new();
    workbook
        .add_worksheet()
        .set_name("Q1 & Q2")
        .unwrap()
        .write_number(0, 0, 1.0)
        .unwrap();
    workbook.define_name("Totals", "='Q1 & Q2'!$A$1").unwrap();
    workbook.save(&path).unwrap();
    replace_parts(&path, &[("xl/worksheets/sheet1.xml", r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1">
      <c r="A1"><v>1</v></c><c r="B1" t="str"><f>IF(A1&gt;0,&quot;up &amp; on&quot;,&quot;down&quot;)</f><v>up &amp; on</v></c>
      <c r="C1" t="inlineStr"><is><t>R&amp;D &#x2014; &lt;draft&gt;</t></is></c>
    </row></sheetData></worksheet>"#.to_string())]);
    let (compatibility, cells) = import_both(&path);
    assert_eq!(
        compatibility.sheets[0].formulas["B1"],
        r#"=IF(A1>0,"up & on","down")"#
    );
    let value = |column| {
        cells
            .iter()
            .find(|cell| cell.row == 1 && cell.column == column)
            .and_then(|cell| cell.display_value.clone())
    };
    assert_eq!(value(2).as_deref(), Some("up & on"));
    assert_eq!(value(3).as_deref(), Some("R&D \u{2014} <draft>"));
    let plan = plan_xlsx_stream(&path, &SpreadsheetOperationContext::default()).unwrap();
    let names = &plan.workbook_features.named_ranges;
    assert_eq!(
        names
            .iter()
            .map(|name| (name.name.as_str(), name.range_ref.as_str()))
            .collect::<Vec<_>>(),
        [("Totals", "'Q1 & Q2'!$A$1")]
    );
}

#[test]
fn importer_sparse_cdata_overlay_respects_preview_window_and_full_sheet_bounds() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("distant-inline-string.xlsx");
    let mut workbook = Workbook::new();
    workbook.add_worksheet().write_number(0, 0, 7.0).unwrap();
    workbook.save(&path).unwrap();
    let worksheet = |cell: &str| {
        format!(
            r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1"><v>7</v></c></row><row r="1048576"><c r="{cell}" t="inlineStr"><is><t><![CDATA[Last cell]]></t></is></c></row></sheetData></worksheet>"#
        )
    };
    replace_parts(
        &path,
        &[("xl/worksheets/sheet1.xml", worksheet("XFD1048576"))],
    );
    let preview = crate::artifact_import::parse_spreadsheet_workbook_model_with_row_limit(
        path.to_str().unwrap(),
        Some(1),
    )
    .unwrap();
    assert!(preview.truncated);
    assert_eq!(preview.sheets[0].rows, vec![vec!["7"]]);

    let full = parse_spreadsheet_workbook_model(path.to_str().unwrap()).unwrap();
    assert!(!full.truncated);
    assert_eq!(full.sheets[0].rows.len(), 1_048_576);
    assert_eq!(full.sheets[0].rows[1_048_575][16_383], "Last cell");
    assert_eq!(
        full.sheets[0].rows.iter().map(Vec::len).sum::<usize>(),
        16_385,
        "sparse rows must not allocate the 17-billion-cell bounding rectangle"
    );

    for invalid in ["XFE1048576", "XFD1048577"] {
        for worksheet in [
            worksheet(invalid),
            worksheet(invalid).replace(
                r#"t="inlineStr"><is><t><![CDATA[Last cell]]></t></is>"#,
                "><v>9</v>",
            ),
        ] {
            replace_parts(&path, &[("xl/worksheets/sheet1.xml", worksheet)]);
            let error = crate::artifact_import::parse_spreadsheet_workbook_model_with_row_limit(
                path.to_str().unwrap(),
                Some(1),
            )
            .unwrap_err();
            assert!(error.contains("outside XLSX worksheet bounds"), "{error}");
        }
    }
}

#[test]
fn importer_preview_preserves_explicit_empty_text_origin() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("empty-string-origin.xlsx");
    let mut workbook = Workbook::new();
    workbook
        .add_worksheet()
        .write_string(0, 0, "placeholder")
        .unwrap();
    workbook.save(&path).unwrap();
    replace_parts(&path, &[("xl/sharedStrings.xml", r#"<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="1" uniqueCount="1"><si><t></t></si></sst>"#.to_string())]);
    for empty in [
        r#"<c r="A1" t="inlineStr"><is><t></t></is></c>"#,
        r#"<c r="A1" t="s"><v>0</v></c>"#,
    ] {
        let worksheet = format!(
            r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1">{empty}</row><row r="2"><c r="A2"><v>7</v></c></row></sheetData></worksheet>"#
        );
        replace_parts(&path, &[("xl/worksheets/sheet1.xml", worksheet)]);
        let preview = crate::artifact_import::parse_spreadsheet_workbook_model_with_row_limit(
            path.to_str().unwrap(),
            Some(1),
        )
        .unwrap();
        assert!(preview.truncated);
        assert_eq!(preview.sheets[0].start_row, Some(1));
        assert_eq!(preview.sheets[0].rows, vec![vec![String::new()]]);
        let full = parse_spreadsheet_workbook_model(path.to_str().unwrap()).unwrap();
        assert_eq!(
            full.sheets[0].rows,
            vec![vec![String::new()], vec!["7".to_string()]]
        );
    }
}

#[test]
fn importer_parity_preserves_authored_rich_text_whitespace() {
    let directory = tempdir().unwrap();
    let cases = [
        (
            "default",
            r#"<r><t>North &amp; </t></r><r><t>South</t></r>"#,
            "North & South",
        ),
        (
            "preserve",
            r#"<r><t xml:space="preserve">North &amp; </t></r><r><t>South</t></r>"#,
            "North & South",
        ),
        (
            "explicit-default",
            r#"<r><t xml:space="default">North &amp; </t></r><r><t>South</t></r>"#,
            "North & South",
        ),
        (
            "nbsp",
            r#"<r><t>North&#160;</t></r><r><t>South</t></r>"#,
            "North\u{a0}South",
        ),
        (
            "cdata",
            r#"<r><t><![CDATA[North & ]]></t></r><r><t>South</t></r>"#,
            "North & South",
        ),
        (
            "escaped-space",
            r#"<r><t>North_x0020_</t></r><r><t>South</t></r>"#,
            "North South",
        ),
        (
            "phonetic",
            r#"<r><t>North </t></r><rPh sb="0" eb="5"><t>IGNORE</t></rPh><r><t>South</t></r>"#,
            "North South",
        ),
    ];
    for (name, runs, expected) in cases {
        for shared in [false, true] {
            let path = directory.path().join(format!("{name}-{shared}.xlsx"));
            let mut workbook = Workbook::new();
            workbook.add_worksheet().write_string(0, 0, "seed").unwrap();
            workbook.save(&path).unwrap();
            let cell = if shared {
                "<c r=\"A1\" t=\"s\"><v>0</v></c>".to_string()
            } else {
                format!("<c r=\"A1\" t=\"inlineStr\"><is>{runs}</is></c>")
            };
            replace_parts(
                &path,
                &[
                    (
                        "xl/sharedStrings.xml",
                        format!(
                            r#"<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><si>{runs}</si></sst>"#
                        ),
                    ),
                    (
                        "xl/worksheets/sheet1.xml",
                        format!(
                            r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1">{cell}</row></sheetData></worksheet>"#
                        ),
                    ),
                ],
            );
            let (compatibility, _) = import_both(&path);
            assert_eq!(
                compatibility.sheets[0].rows[0][0], expected,
                "{name}, shared={shared}"
            );
        }
    }
}
