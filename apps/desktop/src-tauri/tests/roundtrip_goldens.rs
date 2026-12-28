//! xlsx round-trip goldens: import -> spreadsheet model -> export -> re-import.
//!
//! Drives the REAL paths the app uses: `parse_spreadsheet_workbook_model`
//! (calamine import), `storage::spreadsheet_model::create_model` (DuckDB
//! materialization plus source-package retention), the op ledger
//! (`spreadsheet::apply_operations`) for edits, and
//! `export_artifact_mode_to_path` for export — which prefers zip surgery
//! (patching the retained package in place, structural edits and sheet
//! add/rename/delete included) and falls back to the rust_xlsxwriter
//! rebuild only when no package exists or the patch itself fails.
//!
//! TODO: replace the generated fixtures below with donated real-world models.
//! Until then the builders write representative workbooks via rust_xlsxwriter
//! to a tempdir, and any `*.xlsx` dropped into `fixtures/roundtrip/` is picked
//! up automatically by `donated_fixture_workbooks_round_trip`.
//!
//! The zip-surgery goldens are load-bearing for the master plan's trust
//! story: number formats, column widths, boolean cell types, numeric-looking
//! text, macros (`vbaProject.bin`), and image parts must survive an
//! import -> edit -> export trip. These assertions used to be the
//! expected-failure inventory of the rewrite-everything exporter; surgery
//! flipped them to positive checks.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use base64::Engine as _;
use rusqlite::Connection;
use rust_xlsxwriter::{Color, Format, FormatBorder, Formula, Image, Workbook};
use serde_json::json;

use glasswork_lib::spreadsheet::ops::{
    SpreadsheetAlignDirective, SpreadsheetBorderDirective, SpreadsheetCellEdit,
    SpreadsheetCellStyleEdit, SpreadsheetModelOperation, SpreadsheetNumberFormat,
};
use glasswork_lib::spreadsheet::{apply_operations, redo, undo};
use glasswork_lib::storage::db;
use glasswork_lib::storage::spreadsheet_model::{
    create_model, SpreadsheetModelCreateInput, SpreadsheetModelSheetInput,
};
use glasswork_lib::{
    export_artifact_mode_to_path, parse_spreadsheet_workbook_model, ArtifactModeExportRequest,
    ImportedSpreadsheetModel, ImportedSpreadsheetSheet,
};

const NEGATIVE_PAREN_FORMAT: &str = "#,##0;(#,##0)";

fn ensure_db_initialized() {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        let conn = Connection::open_in_memory().expect("open in-memory sqlite");
        db::init_with_connection(conn).expect("init test DB");
    });
}

// ── Fixture builders ───────────────────────────────────────────
// TODO: replace with donated real-world models (see fixtures/roundtrip/).

/// Multi-sheet workbook with numbers, text, booleans, a same-sheet formula,
/// and cross-sheet formulas.
fn write_multi_sheet_fixture(dir: &Path) -> PathBuf {
    let path = dir.join("multi_sheet_types.xlsx");
    let mut workbook = Workbook::new();

    let inputs = workbook.add_worksheet();
    inputs.set_name("Inputs").unwrap();
    inputs.write_string(0, 0, "Metric").unwrap();
    inputs.write_string(0, 1, "FY27E").unwrap();
    inputs.write_string(1, 0, "Revenue").unwrap();
    inputs.write_number(1, 1, 1250.0).unwrap();
    inputs.write_string(2, 0, "Growth").unwrap();
    inputs.write_number(2, 1, 0.08).unwrap();
    inputs.write_string(3, 0, "Audited").unwrap();
    inputs.write_boolean(3, 1, true).unwrap();

    let summary = workbook.add_worksheet();
    summary.set_name("Summary").unwrap();
    summary.write_string(0, 0, "Next revenue").unwrap();
    summary
        .write_formula(0, 1, "=Inputs!B2*(1+Inputs!B3)")
        .unwrap();
    summary.write_string(1, 0, "Double").unwrap();
    summary.write_formula(1, 1, "=B1*2").unwrap();

    workbook.save(&path).unwrap();
    path
}

/// The multi-sheet fixture rewritten the way openpyxl writes packages: the
/// relationships prefix `r` is declared on each `<sheet>` element and on no
/// root, so a `<sheet>` or `<drawing>` that surgery inserts must bind `r`
/// itself.
fn write_element_local_relationship_prefix_fixture(dir: &Path) -> PathBuf {
    const RELATIONSHIPS_DECLARATION: &str =
        r#" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;
    let base = write_multi_sheet_fixture(dir);
    let path = dir.join("element_local_relationship_prefix.xlsx");
    let input = std::fs::File::open(&base).unwrap();
    let mut archive = zip::ZipArchive::new(input).unwrap();
    let output = std::fs::File::create(&path).unwrap();
    let mut writer = zip::ZipWriter::new(output);
    let options = zip::write::SimpleFileOptions::default();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).unwrap();
        let name = entry.name().unwrap().into_owned();
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        let strips_root_declaration =
            name == "xl/workbook.xml" || name.starts_with("xl/worksheets/sheet");
        if strips_root_declaration {
            let xml = String::from_utf8(bytes).unwrap();
            assert!(
                xml.contains(RELATIONSHIPS_DECLARATION),
                "{name} declares xmlns:r on its root in the generated fixture"
            );
            let mut xml = xml.replace(RELATIONSHIPS_DECLARATION, "");
            if name == "xl/workbook.xml" {
                xml = xml.replace(
                    r#"" r:id=""#,
                    &format!(r#""{RELATIONSHIPS_DECLARATION} r:id=""#),
                );
                assert!(
                    xml.contains(r#"xmlns:r="http"#),
                    "each <sheet> binds r: {xml}"
                );
            }
            bytes = xml.into_bytes();
        }
        writer.start_file(name, options).unwrap();
        writer.write_all(&bytes).unwrap();
    }
    writer.finish().unwrap();
    path
}

/// Workbook exercising number formats (incl. the negative-parens format),
/// column widths, a boolean, and numeric-looking text.
fn write_formats_fixture(dir: &Path) -> PathBuf {
    let path = dir.join("formats_and_widths.xlsx");
    let mut workbook = Workbook::new();

    let formats = workbook.add_worksheet();
    formats.set_name("Formats").unwrap();
    formats.set_column_width(0, 30).unwrap();
    formats.set_column_width(1, 18).unwrap();
    let paren = Format::new().set_num_format(NEGATIVE_PAREN_FORMAT);
    let percent = Format::new().set_num_format("0.0%");
    formats.write_string(0, 0, "Metric").unwrap();
    formats.write_string(0, 1, "Value").unwrap();
    formats.write_string(1, 0, "EBIT").unwrap();
    formats
        .write_number_with_format(1, 1, -12345.0, &paren)
        .unwrap();
    formats.write_string(2, 0, "Margin").unwrap();
    formats
        .write_number_with_format(2, 1, 0.125, &percent)
        .unwrap();
    formats.write_string(3, 0, "Final").unwrap();
    formats.write_boolean(3, 1, false).unwrap();

    let traps = workbook.add_worksheet();
    traps.set_name("TextTraps").unwrap();
    traps.write_string(0, 0, "Comma text").unwrap();
    traps.write_string(0, 1, "1,234").unwrap();
    traps.write_string(1, 0, "Percent text").unwrap();
    traps.write_string(1, 1, "10%").unwrap();
    traps.write_string(2, 0, "Dollar text").unwrap();
    traps.write_string(2, 1, "$5").unwrap();

    workbook.save(&path).unwrap();
    path
}

/// Workbook whose ORIGINAL cells carry composed styling: a currency
/// format, a bordered+filled cell, and a date format — the aspects a
/// model-applied style must inherit, never strip.
fn write_original_styling_fixture(dir: &Path) -> PathBuf {
    let path = dir.join("original_styling.xlsx");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet();
    sheet.set_name("Styled").unwrap();
    let currency = Format::new().set_num_format("$#,##0.00");
    let boxed = Format::new()
        .set_border(FormatBorder::Thin)
        .set_background_color(Color::RGB(0xFFF2CC));
    let dated = Format::new().set_num_format("mm-dd-yy");
    sheet.write_string(0, 0, "Label").unwrap();
    sheet
        .write_number_with_format(1, 2, 1234.5, &currency)
        .unwrap();
    sheet.write_number_with_format(2, 3, 42.0, &boxed).unwrap();
    sheet
        .write_number_with_format(3, 4, 45000.0, &dated)
        .unwrap();
    workbook.save(&path).unwrap();
    path
}

/// Three-sheet workbook with a grid that starts away from A1, an interior
/// empty cell, a cross-sheet SUM range, and XML-escaping-sensitive text.
fn write_offset_grid_fixture(dir: &Path) -> PathBuf {
    let path = dir.join("offset_grid.xlsx");
    let mut workbook = Workbook::new();

    let alpha = workbook.add_worksheet();
    alpha.set_name("Alpha").unwrap();
    alpha.write_string(0, 0, "Item").unwrap();
    alpha.write_string(0, 1, "Q1").unwrap();
    alpha.write_string(0, 2, "Q2").unwrap();
    alpha.write_string(1, 0, "Units").unwrap();
    alpha.write_number(1, 1, 10.0).unwrap();
    alpha.write_number(1, 2, 12.0).unwrap();
    alpha.write_string(2, 0, "Price").unwrap();
    alpha.write_number(2, 1, 2.5).unwrap();
    alpha.write_number(2, 2, 3.5).unwrap();
    alpha.write_string(3, 0, "Sales").unwrap();
    alpha.write_formula(3, 1, "=B2*B3").unwrap();
    alpha.write_formula(3, 2, "=C2*C3").unwrap();

    // Grid starts at B2; row 3 has an interior hole at C3.
    let beta = workbook.add_worksheet();
    beta.set_name("Beta").unwrap();
    beta.write_string(1, 1, "Total sales").unwrap();
    beta.write_formula(1, 2, "=SUM(Alpha!B4:C4)").unwrap();
    beta.write_string(2, 1, "Note").unwrap();
    beta.write_string(2, 3, "wide").unwrap();

    let gamma = workbook.add_worksheet();
    gamma.set_name("Gamma").unwrap();
    gamma.write_string(0, 0, "Region").unwrap();
    gamma.write_string(0, 1, "North & South <region>").unwrap();

    workbook.save(&path).unwrap();
    path
}

/// 1x1 transparent PNG.
fn tiny_png() -> Vec<u8> {
    base64::engine::general_purpose::STANDARD
        .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==")
        .expect("decode embedded png")
}

/// Workbook with cells plus an embedded PNG (a drawing + media part the
/// model does not parse).
fn write_image_fixture(dir: &Path) -> PathBuf {
    let path = dir.join("image_embed.xlsx");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet();
    sheet.set_name("Pics").unwrap();
    sheet.write_string(0, 0, "Caption").unwrap();
    sheet.write_string(0, 1, "Logo below").unwrap();
    sheet.write_string(1, 0, "Count").unwrap();
    sheet.write_number(1, 1, 3.0).unwrap();
    let image = Image::new_from_buffer(&tiny_png()).expect("build image from png buffer");
    sheet.insert_image(4, 1, &image).unwrap();
    workbook.save(&path).unwrap();
    path
}

/// The image fixture rewritten so its drawing root binds only `xdr`: `a` is
/// declared on the picture's anchor instead. A chart anchor merged into this
/// drawing must bind `a` itself.
fn write_drawing_root_binds_only_xdr_fixture(dir: &Path) -> PathBuf {
    const DRAWINGML_DECLARATION: &str =
        r#" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main""#;
    let base = write_image_fixture(dir);
    let path = dir.join("drawing_root_binds_only_xdr.xlsx");
    let input = std::fs::File::open(&base).unwrap();
    let mut archive = zip::ZipArchive::new(input).unwrap();
    let output = std::fs::File::create(&path).unwrap();
    let mut writer = zip::ZipWriter::new(output);
    let options = zip::write::SimpleFileOptions::default();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).unwrap();
        let name = entry.name().unwrap().into_owned();
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        if name == "xl/drawings/drawing1.xml" {
            let xml = String::from_utf8(bytes).unwrap();
            assert_eq!(
                xml.matches(DRAWINGML_DECLARATION).count(),
                1,
                "the generated drawing declares xmlns:a once, on its root: {xml}"
            );
            let xml = xml.replace(DRAWINGML_DECLARATION, "").replace(
                "<xdr:twoCellAnchor",
                &format!("<xdr:twoCellAnchor{DRAWINGML_DECLARATION}"),
            );
            assert!(
                xml.contains(&format!("<xdr:twoCellAnchor{DRAWINGML_DECLARATION}")),
                "the picture anchor binds a: {xml}"
            );
            bytes = xml.into_bytes();
        }
        writer.start_file(name, options).unwrap();
        writer.write_all(&bytes).unwrap();
    }
    writer.finish().unwrap();
    path
}

/// One sheet ("Grid") with a distinct style per column — percent format on
/// A, negative-parens format on B, a fill on C — plus custom widths on A/B
/// and a custom height on row 2. The structural-remap goldens shift all of
/// it and assert every piece lands at its new position.
fn write_striped_fixture(dir: &Path) -> PathBuf {
    let path = dir.join("striped_styles.xlsx");
    let mut workbook = Workbook::new();
    let grid = workbook.add_worksheet();
    grid.set_name("Grid").unwrap();
    grid.set_column_width(0, 30).unwrap();
    grid.set_column_width(1, 18).unwrap();
    grid.set_row_height(1, 30).unwrap();
    let percent = Format::new().set_num_format("0.0%");
    let paren = Format::new().set_num_format(NEGATIVE_PAREN_FORMAT);
    let fill = Format::new().set_background_color(Color::RGB(0xFFE599));
    grid.write_string(0, 0, "Margin").unwrap();
    grid.write_string(0, 1, "EBIT").unwrap();
    grid.write_string(0, 2, "Flag").unwrap();
    grid.write_number_with_format(1, 0, 0.125, &percent)
        .unwrap();
    grid.write_number_with_format(1, 1, -12345.0, &paren)
        .unwrap();
    grid.write_number_with_format(1, 2, 7.0, &fill).unwrap();
    workbook.save(&path).unwrap();
    path
}

const DUMMY_VBA: &[u8] = b"GlassWork dummy vbaProject blob \x00\x01\x02\x03\x7f binary-ish";

/// Build an .xlsm by generating an xlsx and zip-injecting a dummy
/// vbaProject.bin with macro-enabled content types and its relationship —
/// the parts surgery must carry byte-identically.
fn write_macro_fixture(dir: &Path) -> PathBuf {
    let base = dir.join("macro_base.xlsx");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet();
    sheet.set_name("Macros").unwrap();
    sheet.write_string(0, 0, "Input").unwrap();
    sheet.write_number(0, 1, 41.0).unwrap();
    sheet.write_string(1, 0, "Doubled").unwrap();
    sheet.write_formula(1, 1, "=B1*2").unwrap();
    workbook.save(&base).unwrap();

    let path = dir.join("macro_fixture.xlsm");
    let input = std::fs::File::open(&base).unwrap();
    let mut archive = zip::ZipArchive::new(input).unwrap();
    let output = std::fs::File::create(&path).unwrap();
    let mut writer = zip::ZipWriter::new(output);
    let options = zip::write::SimpleFileOptions::default();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).unwrap();
        let name = entry.name().unwrap().into_owned();
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        let bytes = match name.as_str() {
            "[Content_Types].xml" => String::from_utf8(bytes)
                .unwrap()
                .replace(
                    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml",
                    "application/vnd.ms-excel.sheet.macroEnabled.main+xml",
                )
                .replace(
                    "</Types>",
                    "<Override PartName=\"/xl/vbaProject.bin\" \
                     ContentType=\"application/vnd.ms-office.vbaProject\"/></Types>",
                )
                .into_bytes(),
            "xl/_rels/workbook.xml.rels" => String::from_utf8(bytes)
                .unwrap()
                .replace(
                    "</Relationships>",
                    "<Relationship Id=\"rIdGlassWorkVba\" \
                     Type=\"http://schemas.microsoft.com/office/2006/relationships/vbaProject\" \
                     Target=\"vbaProject.bin\"/></Relationships>",
                )
                .into_bytes(),
            _ => bytes,
        };
        writer.start_file(name, options).unwrap();
        writer.write_all(&bytes).unwrap();
    }
    writer.start_file("xl/vbaProject.bin", options).unwrap();
    writer.write_all(DUMMY_VBA).unwrap();
    writer.finish().unwrap();
    path
}

// ── Round-trip driver ──────────────────────────────────────────

struct RoundTrip {
    original: ImportedSpreadsheetModel,
    reimported: ImportedSpreadsheetModel,
    export_message: String,
}

/// Import a fixture and materialize the model (retaining the source
/// package). Returns the imported projection and the model id.
fn import_model(
    fixture: &Path,
    work_dir: &Path,
    title: &str,
) -> (ImportedSpreadsheetModel, String) {
    import_model_with_legacy_ghosts(fixture, work_dir, title, &[])
}

/// Older imports omitted empty sheets from the model while retaining their
/// package parts. Recreate that saved-model shape explicitly: current imports
/// correctly include blank worksheets, but export must still preserve ghosts
/// belonging to already-created models.
fn import_model_with_legacy_ghosts(
    fixture: &Path,
    work_dir: &Path,
    title: &str,
    ghosts: &[&str],
) -> (ImportedSpreadsheetModel, String) {
    ensure_db_initialized();
    let mut original = parse_spreadsheet_workbook_model(&fixture.to_string_lossy())
        .expect("import fixture workbook");
    for ghost in ghosts {
        let sheet = original
            .sheets
            .iter()
            .find(|sheet| sheet.name == *ghost)
            .unwrap_or_else(|| panic!("legacy ghost fixture is missing {ghost}"));
        assert!(sheet.rows.is_empty(), "legacy ghost {ghost} must be empty");
        assert!(sheet.formulas.is_empty());
    }
    original
        .sheets
        .retain(|sheet| !ghosts.contains(&sheet.name.as_str()));
    assert!(
        !original.sheets.is_empty(),
        "fixture {} imported zero sheets",
        fixture.display()
    );

    // Mirror the compatibility importers: display rows lose formula result
    // types, so typed caches are captured from the source before creation.
    let mut input = SpreadsheetModelCreateInput {
        project_id: None,
        session_id: None,
        title: title.to_string(),
        source_path: Some(fixture.to_string_lossy().into_owned()),
        format: fixture
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("xlsx")
            .to_string(),
        sheets: original
            .sheets
            .iter()
            .map(|sheet| SpreadsheetModelSheetInput {
                name: sheet.name.clone(),
                rows: sheet.rows.clone(),
                formulas: sheet.formulas.clone(),
                number_formats: sheet.number_formats.clone(),
                start_row: sheet.start_row,
                start_column: sheet.start_column,
            })
            .collect(),
        sources: Vec::new(),
        imported_metadata: BTreeMap::new(),
    };
    glasswork_lib::spreadsheet::capture_legacy_formula_caches(&mut input, &Default::default())
        .expect("capture source formula caches");
    let created =
        create_model(&work_dir.join("duckdb"), input).expect("materialize spreadsheet model");
    (original, created.model_id)
}

/// Export the model through the real writer (surgery-preferring) and
/// re-import the result.
fn export_model(model_id: &str, export_path: &Path) -> (ImportedSpreadsheetModel, String) {
    let (_, message) = export_artifact_mode_to_path(
        export_path,
        ArtifactModeExportRequest {
            kind: "spreadsheet".to_string(),
            title: export_path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or("export")
                .to_string(),
            format: "xlsx".to_string(),
            export_id: None,
            model_id: Some(model_id.to_string()),
            snapshot_id: None,
            source_path: None,
            sheet_name: None,
            body_text: None,
            columns: Vec::new(),
            rows: Vec::new(),
            confirm_rebuild: false,
            save_in_place: false,
        },
    )
    .expect("export spreadsheet model to xlsx");

    assert_xlsx_parts_well_formed(export_path);
    let reimported = parse_spreadsheet_workbook_model(&export_path.to_string_lossy())
        .expect("re-import exported workbook");
    (reimported, message)
}

fn round_trip(fixture: &Path, work_dir: &Path, title: &str) -> RoundTrip {
    let (original, model_id) = import_model(fixture, work_dir, title);
    let export_path = work_dir.join(format!("{title}_export.xlsx"));
    let (reimported, export_message) = export_model(&model_id, &export_path);
    RoundTrip {
        original,
        reimported,
        export_message,
    }
}

fn apply_ops(model_id: &str, operations: Vec<SpreadsheetModelOperation>) {
    apply_operations(model_id, "user", operations).expect("apply operations through the op ledger");
}

fn edit_cell(model_id: &str, sheet: &str, cell_ref: &str, value: serde_json::Value) {
    apply_operations(
        model_id,
        "user",
        vec![SpreadsheetModelOperation::SetCells {
            sheet_name: sheet.to_string(),
            cells: vec![SpreadsheetCellEdit {
                cached_value_type: None,
                cell_ref: cell_ref.to_string(),
                value: Some(value),
                formula: None,
                number_format: None,
            }],
        }],
    )
    .expect("apply cell edit through the op ledger");
}

fn cell_at(sheet: &ImportedSpreadsheetSheet, row: usize, col: usize) -> &str {
    sheet
        .rows
        .get(row)
        .and_then(|cells| cells.get(col))
        .map(String::as_str)
        .unwrap_or("")
}

fn assert_sheets_semantically_equal(
    original: &[ImportedSpreadsheetSheet],
    reimported: &[ImportedSpreadsheetSheet],
    label: &str,
) {
    let names = |sheets: &[ImportedSpreadsheetSheet]| {
        sheets.iter().map(|s| s.name.clone()).collect::<Vec<_>>()
    };
    assert_eq!(
        names(original),
        names(reimported),
        "{label}: sheet names changed across round trip"
    );
    for (o, r) in original.iter().zip(reimported) {
        assert_eq!(o.start_row, r.start_row, "{label}/{}: start row", o.name);
        assert_eq!(
            o.start_column, r.start_column,
            "{label}/{}: start column",
            o.name
        );
        assert_eq!(o.formulas, r.formulas, "{label}/{}: formulas", o.name);
        let row_count = o.rows.len().max(r.rows.len());
        for row in 0..row_count {
            let col_count = o
                .rows
                .get(row)
                .map(Vec::len)
                .unwrap_or(0)
                .max(r.rows.get(row).map(Vec::len).unwrap_or(0));
            for col in 0..col_count {
                assert_eq!(
                    cell_at(o, row, col),
                    cell_at(r, row, col),
                    "{label}/{}: cell value at grid row {row}, col {col}",
                    o.name
                );
            }
        }
    }
}

fn zip_entry_bytes(path: &Path, name: &str) -> Vec<u8> {
    let file = std::fs::File::open(path).expect("open xlsx package");
    let mut archive = zip::ZipArchive::new(file).expect("read xlsx zip");
    let mut entry = archive
        .by_name(name)
        .unwrap_or_else(|error| panic!("zip entry {name} present: {error}"));
    let mut bytes = Vec::new();
    entry.read_to_end(&mut bytes).expect("read zip entry");
    bytes
}

fn zip_entry_text(path: &Path, name: &str) -> String {
    String::from_utf8(zip_entry_bytes(path, name)).expect("zip entry is UTF-8")
}

/// The `s="N"` style attribute of a cell in a worksheet part.
fn cell_style_attr(sheet_xml: &str, cell_ref: &str) -> Option<String> {
    let cell_start = sheet_xml.find(&format!("<c r=\"{cell_ref}\""))?;
    let tag_end = cell_start + sheet_xml[cell_start..].find('>')?;
    let tag = &sheet_xml[cell_start..tag_end];
    let style_start = tag.find("s=\"")? + 3;
    let style_len = tag[style_start..].find('"')?;
    Some(tag[style_start..style_start + style_len].to_string())
}

/// Every XML part in the package must be well-formed, every element and
/// attribute prefix bound in scope included — a malformed part is exactly
/// what triggers Excel's "we found a problem with some content" repair
/// dialog, and an unbound `r:id` is what openpyxl and LibreOffice reject.
/// The attribute loop is the load-bearing half: `NsReader` resolves only
/// element names unasked. (The export keeps its own short copy of this
/// pass; nothing is shared across the test/src boundary.)
fn assert_xlsx_parts_well_formed(path: &Path) {
    use quick_xml::{events::Event, name::ResolveResult, NsReader};

    let file = std::fs::File::open(path).expect("open xlsx package");
    let mut archive = zip::ZipArchive::new(file).expect("read xlsx zip");
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).expect("zip entry");
        let name = entry.name().unwrap().into_owned();
        if !(name.ends_with(".xml") || name.ends_with(".rels")) {
            continue;
        }
        let mut xml = String::new();
        entry.read_to_string(&mut xml).expect("read zip entry");
        // XML 1.0 forbids most C0 controls, raw or as character references;
        // quick-xml reads them without complaint, LibreOffice drops the cell
        // and openpyxl refuses the file.
        let forbidden = |character: char| matches!(character, '\u{0}'..='\u{8}' | '\u{B}' | '\u{C}' | '\u{E}'..='\u{1F}' | '\u{FFFE}' | '\u{FFFF}');
        if let Some(character) = xml.chars().find(|character| forbidden(*character)) {
            panic!(
                "{}: part {name} holds U+{:04X}, which XML 1.0 forbids",
                path.display(),
                u32::from(character)
            );
        }
        let mut reader = NsReader::from_str(&xml);
        let unbound = |prefix: Vec<u8>| -> ! {
            panic!(
                "{}: part {name}: prefix {} is not declared in scope",
                path.display(),
                String::from_utf8_lossy(&prefix)
            )
        };
        loop {
            match reader.read_resolved_event() {
                Ok((_, Event::Eof)) => break,
                Ok((ResolveResult::Unknown(prefix), _)) => unbound(prefix),
                Ok((_, Event::Start(start))) | Ok((_, Event::Empty(start))) => {
                    for attribute in start.attributes() {
                        let attribute = attribute.expect("well-formed attribute");
                        if let (ResolveResult::Unknown(prefix), _) =
                            reader.resolver().resolve_attribute(attribute.key)
                        {
                            unbound(prefix);
                        }
                    }
                }
                Ok((_, Event::GeneralRef(reference))) if reference.is_char_ref() => {
                    let character = reference.resolve_char_ref().ok().flatten();
                    assert!(
                        character.is_some_and(|character| !forbidden(character)),
                        "{}: part {name} references a character XML 1.0 forbids: &{};",
                        path.display(),
                        String::from_utf8_lossy(reference.as_ref())
                    );
                }
                Ok(_) => {}
                Err(error) => panic!(
                    "{}: part {name} is not well-formed XML: {error}",
                    path.display()
                ),
            }
        }
    }
}

/// A missing openpyxl skips the check on a developer machine and fails it
/// under CI, where both Rust test jobs install the reader first: a golden
/// that skips there is a golden nothing runs.
fn openpyxl_unavailable<T>() -> Option<T> {
    assert!(
        std::env::var_os("CI").is_none(),
        "openpyxl is not importable under CI; the Rust test job installs it before the goldens run"
    );
    None
}

/// Load the exported workbook through openpyxl with `keep_vba=True`, the
/// canonical third-party check that a macro-enabled package is intact.
/// Skips (returns None) when python3/openpyxl is unavailable in the
/// environment.
fn openpyxl_keep_vba_check(path: &Path) -> Option<Result<(), String>> {
    let script = format!(
        "import openpyxl; openpyxl.load_workbook(r'{}', keep_vba=True); print('ok')",
        path.display()
    );
    for binary in ["python3", "python"] {
        let Ok(output) = std::process::Command::new(binary)
            .arg("-c")
            .arg(&script)
            .output()
        else {
            continue;
        };
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        if output.status.success() {
            return Some(Ok(()));
        }
        if stderr.contains("ModuleNotFoundError") {
            return openpyxl_unavailable();
        }
        return Some(Err(stderr));
    }
    openpyxl_unavailable()
}

/// Inspect one cell's effective style through openpyxl:
/// `bold=<bool>;font=<argb>;fill=<argb>;numfmt=<code>` (empty segment =
/// unset). Skips (returns None) when python3/openpyxl is unavailable.
fn openpyxl_cell_style(path: &Path, sheet: &str, cell: &str) -> Option<Result<String, String>> {
    let script = format!(
        "import openpyxl\n\
         wb = openpyxl.load_workbook(r'{}')\n\
         c = wb['{sheet}']['{cell}']\n\
         font = c.font.color.rgb if c.font and c.font.color and c.font.color.type == 'rgb' else ''\n\
         fill = c.fill.fgColor.rgb if c.fill and c.fill.fill_type == 'solid' else ''\n\
         numfmt = c.number_format if c.number_format != 'General' else ''\n\
         print(f'bold={{bool(c.font.bold)}};font={{font}};fill={{fill}};numfmt={{numfmt}}')",
        path.display()
    );
    for binary in ["python3", "python"] {
        let Ok(output) = std::process::Command::new(binary)
            .arg("-c")
            .arg(&script)
            .output()
        else {
            continue;
        };
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        if output.status.success() {
            return Some(Ok(String::from_utf8_lossy(&output.stdout)
                .trim()
                .to_string()));
        }
        if stderr.contains("ModuleNotFoundError") {
            return openpyxl_unavailable();
        }
        return Some(Err(stderr));
    }
    openpyxl_unavailable()
}

/// Inspect one cell's effective borders and alignment through openpyxl:
/// `top=<style>:<argb>;right=…;bottom=…;left=…;h=<horizontal>;v=<vertical>`
/// (empty segment = unset). Skips (returns None) when python3/openpyxl is
/// unavailable.
fn openpyxl_border_align(path: &Path, sheet: &str, cell: &str) -> Option<Result<String, String>> {
    let script = format!(
        "import openpyxl\n\
         wb = openpyxl.load_workbook(r'{}')\n\
         c = wb['{sheet}']['{cell}']\n\
         argb = lambda side: side.color.rgb if side.color and side.color.type == 'rgb' else ''\n\
         edge = lambda side: f'{{side.style}}:{{argb(side)}}' if side and side.style else ''\n\
         b = c.border\n\
         h = c.alignment.horizontal or ''\n\
         v = c.alignment.vertical or ''\n\
         print(f'top={{edge(b.top)}};right={{edge(b.right)}};bottom={{edge(b.bottom)}};left={{edge(b.left)}};h={{h}};v={{v}}')",
        path.display()
    );
    for binary in ["python3", "python"] {
        let Ok(output) = std::process::Command::new(binary)
            .arg("-c")
            .arg(&script)
            .output()
        else {
            continue;
        };
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        if output.status.success() {
            return Some(Ok(String::from_utf8_lossy(&output.stdout)
                .trim()
                .to_string()));
        }
        if stderr.contains("ModuleNotFoundError") {
            return openpyxl_unavailable();
        }
        return Some(Err(stderr));
    }
    openpyxl_unavailable()
}

/// The Nth `<xf .../>` inside `<cellXfs>`, 0-based.
fn nth_cell_xf(styles_xml: &str, index: usize) -> Option<String> {
    let start = styles_xml.find("<cellXfs")?;
    let end = start + styles_xml[start..].find("</cellXfs>")?;
    let block = &styles_xml[start..end];
    block.match_indices("<xf").nth(index).map(|(at, _)| {
        let tail = &block[at..];
        let close = tail.find("/>").map(|p| p + 2).unwrap_or(tail.len());
        tail[..close].to_string()
    })
}

/// One attribute's value inside an `<xf .../>` string.
fn xf_attr(xf: &str, name: &str) -> Option<String> {
    let at = xf.find(&format!("{name}=\""))? + name.len() + 2;
    let end = at + xf[at..].find('"')?;
    Some(xf[at..end].to_string())
}

fn style_op(sheet: &str, styles: Vec<SpreadsheetCellStyleEdit>) -> SpreadsheetModelOperation {
    SpreadsheetModelOperation::SetCellStyles {
        sheet_name: sheet.to_string(),
        styles,
    }
}

fn style_edit(
    cell: &str,
    font_color: Option<&str>,
    bold: Option<bool>,
    fill_color: Option<&str>,
) -> SpreadsheetCellStyleEdit {
    SpreadsheetCellStyleEdit {
        cell: cell.to_string(),
        font_color: font_color.map(|color| Some(color.to_string())),
        bold: bold.map(Some),
        fill_color: fill_color.map(|color| Some(color.to_string())),
        ..Default::default()
    }
}

/// A style edit carrying an edge-set border directive and/or alignment.
fn border_align_edit(
    cell: &str,
    border: Option<(&str, &str, Option<&str>)>, // (edges, style, color)
    align: Option<(Option<&str>, Option<&str>)>, // (h, v)
) -> SpreadsheetCellStyleEdit {
    SpreadsheetCellStyleEdit {
        cell: cell.to_string(),
        border: border.map(|(edges, style, color)| {
            Some(SpreadsheetBorderDirective {
                edges: Some(edges.to_string()),
                style: Some(style.to_string()),
                color: color.map(str::to_string),
                ..Default::default()
            })
        }),
        align: align.map(|(h, v)| {
            Some(SpreadsheetAlignDirective {
                h: h.map(|value| Some(value.to_string())),
                v: v.map(|value| Some(value.to_string())),
            })
        }),
        ..Default::default()
    }
}

// ── Tests ──────────────────────────────────────────────────────

#[test]
fn generated_fixtures_round_trip_values_formulas_and_sheet_names() {
    let dir = tempfile::tempdir().unwrap();

    let multi = write_multi_sheet_fixture(dir.path());
    let trip = round_trip(&multi, dir.path(), "multi_sheet_types");
    // Unedited-save idempotence: a zero-op export IS the imported file.
    assert!(
        trip.export_message.contains("Unedited export"),
        "an unedited workbook must export as the byte-identical copy: {}",
        trip.export_message
    );
    assert_eq!(
        std::fs::read(&multi).unwrap(),
        std::fs::read(dir.path().join("multi_sheet_types_export.xlsx")).unwrap(),
        "an unedited save must be byte-identical to the imported original"
    );
    assert_sheets_semantically_equal(&trip.original.sheets, &trip.reimported.sheets, "multi");
    // Cross-sheet formula survives verbatim.
    assert_eq!(
        trip.reimported.sheets[1].formulas.get("B1"),
        Some(&"=Inputs!B2*(1+Inputs!B3)".to_string()),
        "cross-sheet formula should survive the round trip"
    );

    let offset = write_offset_grid_fixture(dir.path());
    let trip = round_trip(&offset, dir.path(), "offset_grid");
    assert_sheets_semantically_equal(&trip.original.sheets, &trip.reimported.sheets, "offset");
    let beta = &trip.reimported.sheets[1];
    assert_eq!(beta.start_row, Some(2), "Beta grid starts at row 2");
    assert_eq!(beta.start_column, Some(2), "Beta grid starts at column B");
    assert_eq!(
        beta.formulas.get("C2"),
        Some(&"=SUM(Alpha!B4:C4)".to_string()),
        "cross-sheet SUM range should survive the round trip"
    );
}

/// Stable-append shared strings (SL2 diff-churn follow-up): the exported
/// table always seeds from the original part, so original entries keep
/// their indices forever and new strings append at the tail. The pin: a
/// NEW string written on one sheet leaves every other sheet's worksheet
/// part byte-identical to the unedited export — before this policy, the
/// table rebuilt in first-use walk order and one membership change
/// renumbered every downstream sheet's `t="s"` indices.
#[test]
fn zip_surgery_string_edit_never_renumbers_other_sheets() {
    ensure_db_initialized();
    let dir = tempfile::tempdir().unwrap();
    let fixture = write_multi_sheet_fixture(dir.path());

    // Baseline export AFTER a membership-neutral numeric probe: the first
    // edit hydrates IronCalc and materializes real formula caches, so
    // both exports below are post-hydration and cache-stable — the only
    // difference between them is the string membership change.
    let (_original, model_id) = import_model(&fixture, dir.path(), "stable_append_base");
    edit_cell(&model_id, "Inputs", "Z99", json!(0.0));
    let unedited_path = dir.path().join("stable_append_baseline.xlsx");
    let (_, unedited_message) = export_model(&model_id, &unedited_path);
    assert!(
        unedited_message.contains("Lossless in-place export"),
        "expected the surgery path: {unedited_message}"
    );

    // The original si sequence survives at its original positions.
    let si_sequence = |xml: &str| match xml.find("<si") {
        Some(start) => xml[start..].trim_end_matches("</sst>").to_string(),
        None => String::new(),
    };
    let fixture_sst = zip_entry_text(&fixture, "xl/sharedStrings.xml");
    let unedited_sst = zip_entry_text(&unedited_path, "xl/sharedStrings.xml");
    assert!(
        si_sequence(&unedited_sst).starts_with(&si_sequence(&fixture_sst)),
        "the original si entries must seed the exported table in order"
    );

    // A brand-new string on Inputs — a membership change.
    edit_cell(&model_id, "Inputs", "A5", json!("Brand new label"));
    let edited_path = dir.path().join("stable_append_edited.xlsx");
    let (reimported, edited_message) = export_model(&model_id, &edited_path);
    assert!(
        edited_message.contains("Lossless in-place export"),
        "expected the surgery path: {edited_message}"
    );
    let inputs = &reimported.sheets[0];
    assert_eq!(cell_at(inputs, 4, 0), "Brand new label");

    // The churn pin: Summary's worksheet part is byte-identical between
    // the unedited and edited exports — no index shifted under it.
    let summary_unedited = zip_entry_text(&unedited_path, "xl/worksheets/sheet2.xml");
    let summary_edited = zip_entry_text(&edited_path, "xl/worksheets/sheet2.xml");
    if summary_unedited != summary_edited {
        let idx = summary_unedited
            .bytes()
            .zip(summary_edited.bytes())
            .position(|(a, b)| a != b)
            .unwrap_or(summary_unedited.len().min(summary_edited.len()));
        let lo = idx.saturating_sub(160);
        eprintln!(
            "DIVERGE at byte {idx}:\nUNEDITED: {}\nEDITED:   {}",
            &summary_unedited[lo..(idx + 200).min(summary_unedited.len())],
            &summary_edited[lo..(idx + 200).min(summary_edited.len())]
        );
    }
    assert_eq!(
        summary_unedited, summary_edited,
        "a string edit on Inputs must not renumber Summary's cells"
    );

    // And the new string appended at the tail: the edited table extends
    // the unedited one instead of reordering it.
    let edited_sst = zip_entry_text(&edited_path, "xl/sharedStrings.xml");
    assert!(
        si_sequence(&edited_sst).starts_with(&si_sequence(&unedited_sst)),
        "the edited table must extend the unedited table in place"
    );
    assert!(
        si_sequence(&edited_sst).ends_with("<si><t>Brand new label</t></si>"),
        "the new string must append at the tail: {edited_sst}"
    );
}

/// `<dimension>` is a used-range hint that openpyxl's read_only mode trusts:
/// cells past it are dropped. Surgery keeps the element byte-identical while
/// the cells stay inside it and grows it once an edit reaches past it.
#[test]
fn zip_surgery_grows_the_dimension_when_edits_extend_the_used_range() {
    ensure_db_initialized();
    let dir = tempfile::tempdir().unwrap();
    let fixture = write_multi_sheet_fixture(dir.path());
    let dimension = |xml: &str| {
        let start = xml.find("<dimension").expect("worksheet has a dimension");
        xml[start..start + xml[start..].find('>').unwrap() + 1].to_string()
    };
    assert_eq!(
        dimension(&zip_entry_text(&fixture, "xl/worksheets/sheet1.xml")),
        r#"<dimension ref="A1:B4"/>"#
    );

    let (_original, model_id) = import_model(&fixture, dir.path(), "dimension_growth");
    edit_cell(&model_id, "Inputs", "B2", json!(1300.0));
    let inside_path = dir.path().join("dimension_inside.xlsx");
    let (_, message) = export_model(&model_id, &inside_path);
    assert!(
        message.contains("Lossless in-place export"),
        "expected the surgery path: {message}"
    );
    assert_eq!(
        dimension(&zip_entry_text(&inside_path, "xl/worksheets/sheet1.xml")),
        r#"<dimension ref="A1:B4"/>"#
    );

    edit_cell(&model_id, "Inputs", "D5", json!(7.0));
    let past_path = dir.path().join("dimension_past.xlsx");
    let (_, message) = export_model(&model_id, &past_path);
    assert!(
        message.contains("Lossless in-place export"),
        "expected the surgery path: {message}"
    );
    assert_eq!(
        dimension(&zip_entry_text(&past_path, "xl/worksheets/sheet1.xml")),
        r#"<dimension ref="A1:D5"/>"#
    );
    assert_eq!(
        zip_entry_text(&inside_path, "xl/worksheets/sheet2.xml"),
        zip_entry_text(&past_path, "xl/worksheets/sheet2.xml"),
        "an edit on Inputs must leave Summary's part byte-identical"
    );
}

/// The zip-surgery flip of the old expected-failure inventory: number
/// formats, column widths, boolean cell types, and numeric-looking text all
/// survive an import -> edit-one-cell -> export trip, because the export
/// patches the original package instead of rewriting it.
#[test]
fn zip_surgery_preserves_formats_widths_and_cell_types() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = write_formats_fixture(dir.path());
    let (original, model_id) = import_model(&fixture, dir.path(), "formats_and_widths");

    // Edit ONE cell through the real op path: Margin 0.125 -> 0.2.
    edit_cell(&model_id, "Formats", "B3", json!("0.2"));

    let export_path = dir.path().join("formats_and_widths_export.xlsx");
    let (reimported, message) = export_model(&model_id, &export_path);
    assert!(
        message.contains("Lossless in-place export"),
        "expected the surgery path: {message}"
    );

    // Values and text still round-trip; the edited cell carries its new value.
    let formats_sheet = &reimported.sheets[0];
    assert_eq!(formats_sheet.name, "Formats");
    assert_eq!(cell_at(formats_sheet, 1, 0), "EBIT");
    assert_eq!(cell_at(formats_sheet, 1, 1), "-12345");
    assert_eq!(cell_at(formats_sheet, 2, 1), "0.2", "edited cell value");

    // FLIPPED (number formats): no format was edited, so the styles part is
    // byte-identical — the negative-parens format survives.
    let fixture_styles = zip_entry_text(&fixture, "xl/styles.xml");
    let exported_styles = zip_entry_text(&export_path, "xl/styles.xml");
    assert!(
        fixture_styles.contains(NEGATIVE_PAREN_FORMAT),
        "fixture must carry the negative-parens number format"
    );
    assert_eq!(
        fixture_styles, exported_styles,
        "styles.xml must be byte-identical when no format was edited"
    );

    // FLIPPED (column widths): the <cols> block is outside sheetData and
    // survives verbatim.
    let fixture_sheet = zip_entry_text(&fixture, "xl/worksheets/sheet1.xml");
    let exported_sheet = zip_entry_text(&export_path, "xl/worksheets/sheet1.xml");
    assert!(
        fixture_sheet.contains("customWidth"),
        "fixture must carry custom column widths"
    );
    assert!(
        exported_sheet.contains("customWidth"),
        "column widths must survive surgery export"
    );
    let fixture_cols = {
        let start = fixture_sheet.find("<cols>").expect("fixture cols block");
        let end = fixture_sheet.find("</cols>").unwrap() + "</cols>".len();
        &fixture_sheet[start..end]
    };
    assert!(
        exported_sheet.contains(fixture_cols),
        "the <cols> block must survive verbatim"
    );

    // Untouched cells keep their exact style assignment (s= index), and the
    // edited cell keeps the percent style the file gave it.
    for cell_ref in ["B2", "B3"] {
        let fixture_style = cell_style_attr(&fixture_sheet, cell_ref)
            .unwrap_or_else(|| panic!("fixture cell {cell_ref} has a style"));
        let exported_style = cell_style_attr(&exported_sheet, cell_ref)
            .unwrap_or_else(|| panic!("exported cell {cell_ref} has a style"));
        assert_eq!(
            fixture_style, exported_style,
            "cell {cell_ref} must keep its original style index"
        );
    }

    // FLIPPED (boolean type): the untouched boolean cell stays t="b".
    assert!(
        fixture_sheet.contains("t=\"b\""),
        "fixture must carry a boolean-typed cell"
    );
    assert_eq!(cell_at(formats_sheet, 3, 1), "FALSE");
    assert!(
        exported_sheet.contains("t=\"b\""),
        "boolean cells must survive surgery export as booleans"
    );

    // FLIPPED (numeric-looking text): stored text is re-emitted as text, so
    // "1,234", "10%", and "$5" are no longer coerced into numbers.
    let traps_original = &original.sheets[1];
    let traps_reimported = &reimported.sheets[1];
    for (row, expected) in [(0, "1,234"), (1, "10%"), (2, "$5")] {
        assert_eq!(cell_at(traps_original, row, 1), expected);
        assert_eq!(
            cell_at(traps_reimported, row, 1),
            expected,
            "numeric-looking text must survive surgery export"
        );
    }
}

/// Number formats applied through the op ledger append to the styles part
/// without disturbing what the original package carried.
#[test]
fn zip_surgery_appends_new_number_formats_without_disturbing_styles() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = write_formats_fixture(dir.path());
    let (_, model_id) = import_model(&fixture, dir.path(), "formats_append");

    apply_operations(
        &model_id,
        "user",
        vec![SpreadsheetModelOperation::SetCells {
            sheet_name: "Formats".to_string(),
            cells: vec![SpreadsheetCellEdit {
                cached_value_type: None,
                cell_ref: "D2".to_string(),
                value: Some(json!(1.5)),
                formula: None,
                number_format: Some(SpreadsheetNumberFormat::Code("0.000".to_string())),
            }],
        }],
    )
    .expect("apply formatted edit");

    let export_path = dir.path().join("formats_append_export.xlsx");
    let (_, message) = export_model(&model_id, &export_path);
    assert!(
        message.contains("Lossless in-place export"),
        "expected the surgery path: {message}"
    );

    let fixture_styles = zip_entry_text(&fixture, "xl/styles.xml");
    let exported_styles = zip_entry_text(&export_path, "xl/styles.xml");
    // Everything the fixture carried is still there...
    assert!(exported_styles.contains(NEGATIVE_PAREN_FORMAT));
    assert!(exported_styles.contains("0.0%"));
    // ...plus the new format, appended, with the cell pointing at it.
    assert!(
        !fixture_styles.contains("0.000\""),
        "fixture must not already carry the appended format"
    );
    assert!(
        exported_styles.contains("formatCode=\"0.000\""),
        "the op-ledger number format must land in the styles part: {exported_styles}"
    );
    let exported_sheet = zip_entry_text(&export_path, "xl/worksheets/sheet1.xml");
    assert!(
        cell_style_attr(&exported_sheet, "D2").is_some(),
        "the formatted cell must carry a style index"
    );
}

/// Track D golden: cell styles survive the SURGERY export — appended
/// font/fill entries in styles.xml, a COMPOSED xf when the cell also holds
/// a number format, a format-only placeholder for a styled EMPTY cell, and
/// original styling untouched. Verified through openpyxl where available.
#[test]
fn zip_surgery_exports_cell_styles_and_composes_with_number_formats() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = write_formats_fixture(dir.path());
    let (_, model_id) = import_model(&fixture, dir.path(), "cell_styles_surgery");

    // D2 gets a value + number format + font/bold style (must compose into
    // ONE xf); E3 is an EMPTY cell that gets only a fill.
    apply_ops(
        &model_id,
        vec![
            SpreadsheetModelOperation::SetCells {
                sheet_name: "Formats".to_string(),
                cells: vec![SpreadsheetCellEdit {
                    cached_value_type: None,
                    cell_ref: "D2".to_string(),
                    value: Some(json!(1.5)),
                    formula: None,
                    number_format: Some(SpreadsheetNumberFormat::Code("0.000".to_string())),
                }],
            },
            style_op(
                "Formats",
                vec![
                    style_edit("D2", Some("#0000FF"), Some(true), None),
                    style_edit("E3", None, None, Some("#FFF2CC")),
                ],
            ),
        ],
    );

    let export_path = dir.path().join("cell_styles_surgery_export.xlsx");
    let (_, message) = export_model(&model_id, &export_path);
    assert!(
        message.contains("Lossless in-place export"),
        "styled models must stay on the surgery path: {message}"
    );

    let exported_styles = zip_entry_text(&export_path, "xl/styles.xml");
    // The fixture's own styling is untouched...
    assert!(exported_styles.contains(NEGATIVE_PAREN_FORMAT));
    // ...the appended font and fill are present...
    assert!(
        exported_styles.contains(r#"<color rgb="FF0000FF"/>"#) && exported_styles.contains("<b/>"),
        "appended bold blue font missing: {exported_styles}"
    );
    assert!(
        exported_styles.contains(r#"<fgColor rgb="FFFFF2CC"/>"#),
        "appended solid fill missing: {exported_styles}"
    );
    // ...and D2's xf composes number format AND font in one entry.
    let exported_sheet = zip_entry_text(&export_path, "xl/worksheets/sheet1.xml");
    let d2_style: usize = cell_style_attr(&exported_sheet, "D2")
        .expect("styled cell carries a style index")
        .parse()
        .unwrap();
    let d2_xf = nth_cell_xf(&exported_styles, d2_style).expect("xf exists at D2's index");
    assert!(
        d2_xf.contains("applyNumberFormat=\"1\"")
            && d2_xf.contains("applyFont=\"1\"")
            && !d2_xf.contains("fontId=\"0\""),
        "D2 must get ONE composed xf with format and font: {d2_xf}"
    );
    // The styled empty cell exports as a format-only placeholder.
    let e3_style = cell_style_attr(&exported_sheet, "E3").expect("styled empty cell exports");
    let e3_xf = nth_cell_xf(&exported_styles, e3_style.parse().unwrap()).unwrap();
    assert!(
        e3_xf.contains("applyFill=\"1\""),
        "E3's xf must apply the fill: {e3_xf}"
    );

    match openpyxl_cell_style(&export_path, "Formats", "D2") {
        Some(Ok(style)) => assert_eq!(style, "bold=True;font=FF0000FF;fill=;numfmt=0.000"),
        Some(Err(stderr)) => panic!("openpyxl failed on the styled export: {stderr}"),
        None => eprintln!("openpyxl unavailable; skipping style check"),
    }
    match openpyxl_cell_style(&export_path, "Formats", "E3") {
        Some(Ok(style)) => assert_eq!(style, "bold=False;font=;fill=FFFFF2CC;numfmt="),
        Some(Err(stderr)) => panic!("openpyxl failed on the styled export: {stderr}"),
        None => {}
    }
}

/// FINDING regression golden: model styling applied over ORIGINALLY
/// formatted cells must inherit the original formatting instead of
/// silently stripping it. Bolding a currency-formatted cell keeps the
/// currency format; AutoColoring a bordered/filled cell keeps the border
/// and fill; bolding a date-formatted cell keeps the date format.
/// Verified through openpyxl where available.
#[test]
fn zip_surgery_styling_over_original_formatting_inherits_it() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = write_original_styling_fixture(dir.path());
    let (_, model_id) = import_model(&fixture, dir.path(), "original_styling");

    // C2 is currency-formatted: bold it. D3 is bordered + filled:
    // AutoColor it blue. E4 is date-formatted: bold it.
    apply_ops(
        &model_id,
        vec![style_op(
            "Styled",
            vec![
                style_edit("C2", None, Some(true), None),
                style_edit("D3", Some("#0000FF"), None, None),
                style_edit("E4", None, Some(true), None),
            ],
        )],
    );

    let export_path = dir.path().join("original_styling_export.xlsx");
    let (_, message) = export_model(&model_id, &export_path);
    assert!(
        message.contains("Lossless in-place export"),
        "styled models must stay on the surgery path: {message}"
    );

    let fixture_styles = zip_entry_text(&fixture, "xl/styles.xml");
    let fixture_sheet = zip_entry_text(&fixture, "xl/worksheets/sheet1.xml");
    let exported_styles = zip_entry_text(&export_path, "xl/styles.xml");
    let exported_sheet = zip_entry_text(&export_path, "xl/worksheets/sheet1.xml");
    let exported_xf = |cell: &str| -> String {
        let index: usize = cell_style_attr(&exported_sheet, cell)
            .unwrap_or_else(|| panic!("exported cell {cell} has a style"))
            .parse()
            .unwrap();
        nth_cell_xf(&exported_styles, index)
            .unwrap_or_else(|| panic!("exported xf for {cell} exists"))
    };
    let fixture_xf = |cell: &str| -> String {
        let index: usize = cell_style_attr(&fixture_sheet, cell)
            .unwrap_or_else(|| panic!("fixture cell {cell} has a style"))
            .parse()
            .unwrap();
        nth_cell_xf(&fixture_styles, index)
            .unwrap_or_else(|| panic!("fixture xf for {cell} exists"))
    };

    // The bolded currency cell keeps the ORIGINAL numFmtId; the AutoColored
    // cell keeps the ORIGINAL borderId and fillId (both non-default).
    let c2 = exported_xf("C2");
    assert_eq!(
        xf_attr(&c2, "numFmtId"),
        xf_attr(&fixture_xf("C2"), "numFmtId"),
        "bolding must not strip the original currency format: {c2}"
    );
    let d3 = exported_xf("D3");
    let d3_original = fixture_xf("D3");
    for aspect in ["borderId", "fillId"] {
        let original = xf_attr(&d3_original, aspect).expect("fixture aspect present");
        assert_ne!(original, "0", "fixture D3 must carry a real {aspect}");
        assert_eq!(
            xf_attr(&d3, aspect).as_deref(),
            Some(original.as_str()),
            "AutoColor must not strip the original {aspect}: {d3}"
        );
    }
    let e4 = exported_xf("E4");
    assert_eq!(
        xf_attr(&e4, "numFmtId"),
        xf_attr(&fixture_xf("E4"), "numFmtId"),
        "bolding must not strip the original date format: {e4}"
    );

    // Third-party truth: openpyxl sees both the model style AND the
    // original formatting on each cell.
    match openpyxl_cell_style(&export_path, "Styled", "C2") {
        Some(Ok(style)) => assert_eq!(style, "bold=True;font=;fill=;numfmt=$#,##0.00"),
        Some(Err(stderr)) => panic!("openpyxl failed on the styled export: {stderr}"),
        None => eprintln!("openpyxl unavailable; skipping style check"),
    }
    match openpyxl_cell_style(&export_path, "Styled", "D3") {
        Some(Ok(style)) => assert!(
            style.starts_with("bold=False;font=FF0000FF;fill=FF") && style.contains("FFF2CC"),
            "AutoColored cell keeps its fill: {style}"
        ),
        Some(Err(stderr)) => panic!("openpyxl failed on the styled export: {stderr}"),
        None => eprintln!("openpyxl unavailable; skipping style check"),
    }
    match openpyxl_cell_style(&export_path, "Styled", "E4") {
        Some(Ok(style)) => assert_eq!(style, "bold=True;font=;fill=;numfmt=mm-dd-yy"),
        Some(Err(stderr)) => panic!("openpyxl failed on the styled export: {stderr}"),
        None => eprintln!("openpyxl unavailable; skipping style check"),
    }
}

/// Slice-2 golden: model borders and alignment survive the surgery path.
/// A model border on a cell whose ORIGINAL styling had a fill keeps the
/// fill (border replaces only the border element); alignment-only styling
/// on a currency-formatted cell keeps the format and inherits the
/// original borderId. Verified through openpyxl where available.
#[test]
fn zip_surgery_exports_borders_and_alignment() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = write_original_styling_fixture(dir.path());
    let (_, model_id) = import_model(&fixture, dir.path(), "borders_alignment");

    // D3 is bordered + filled by the FILE: outline it medium with a double
    // red bottom (two entries on one cell merge edge-wise). C2 is
    // currency-formatted: center it (alignment ONLY).
    apply_ops(
        &model_id,
        vec![style_op(
            "Styled",
            vec![
                border_align_edit("D3", Some(("outline", "medium", None)), None),
                border_align_edit("D3", Some(("bottom", "double", Some("#FF0000"))), None),
                border_align_edit("C2", None, Some((Some("center"), Some("middle")))),
            ],
        )],
    );

    let export_path = dir.path().join("borders_alignment_export.xlsx");
    let (_, message) = export_model(&model_id, &export_path);
    assert!(
        message.contains("Lossless in-place export"),
        "bordered models must stay on the surgery path: {message}"
    );

    let fixture_styles = zip_entry_text(&fixture, "xl/styles.xml");
    let fixture_sheet = zip_entry_text(&fixture, "xl/worksheets/sheet1.xml");
    let exported_styles = zip_entry_text(&export_path, "xl/styles.xml");
    let exported_sheet = zip_entry_text(&export_path, "xl/worksheets/sheet1.xml");
    let exported_xf = |cell: &str| -> String {
        let index: usize = cell_style_attr(&exported_sheet, cell)
            .unwrap_or_else(|| panic!("exported cell {cell} has a style"))
            .parse()
            .unwrap();
        nth_cell_xf(&exported_styles, index)
            .unwrap_or_else(|| panic!("exported xf for {cell} exists"))
    };
    let fixture_xf = |cell: &str| -> String {
        let index: usize = cell_style_attr(&fixture_sheet, cell)
            .unwrap_or_else(|| panic!("fixture cell {cell} has a style"))
            .parse()
            .unwrap();
        nth_cell_xf(&fixture_styles, index)
            .unwrap_or_else(|| panic!("fixture xf for {cell} exists"))
    };

    // D3: the model border overrides the original borderId, the original
    // fill is inherited untouched.
    let d3 = exported_xf("D3");
    let d3_original = fixture_xf("D3");
    let original_fill = xf_attr(&d3_original, "fillId").expect("fixture D3 carries a fill");
    assert_ne!(original_fill, "0", "fixture D3 must carry a real fill");
    assert_eq!(
        xf_attr(&d3, "fillId").as_deref(),
        Some(original_fill.as_str()),
        "a model border must not strip the original fill: {d3}"
    );
    assert_ne!(
        xf_attr(&d3, "borderId"),
        xf_attr(&d3_original, "borderId"),
        "the model border must override the original border element: {d3}"
    );
    assert_eq!(xf_attr(&d3, "applyBorder").as_deref(), Some("1"), "{d3}");
    // The appended border element: merged edges in ECMA child order.
    assert!(
        exported_styles.contains(
            r#"<border><left style="medium"><color rgb="FF000000"/></left><right style="medium"><color rgb="FF000000"/></right><top style="medium"><color rgb="FF000000"/></top><bottom style="double"><color rgb="FFFF0000"/></bottom><diagonal/></border>"#
        ),
        "appended border element missing: {exported_styles}"
    );

    // C2: alignment only — the currency format and borderId are inherited,
    // the composed <alignment> carries both axes (model "middle" maps to
    // Excel vertical="center").
    let c2 = exported_xf("C2");
    let c2_original = fixture_xf("C2");
    assert_eq!(
        xf_attr(&c2, "numFmtId"),
        xf_attr(&c2_original, "numFmtId"),
        "centering must not strip the original currency format: {c2}"
    );
    assert_eq!(
        xf_attr(&c2, "borderId"),
        xf_attr(&c2_original, "borderId"),
        "alignment-only styling must inherit the original borderId: {c2}"
    );
    assert_eq!(xf_attr(&c2, "applyAlignment").as_deref(), Some("1"), "{c2}");
    assert!(
        c2.contains(r#"<alignment horizontal="center" vertical="center"/>"#),
        "composed alignment child missing: {c2}"
    );

    // Third-party truth: openpyxl sees the borders, the alignment, and the
    // surviving original fill.
    match openpyxl_border_align(&export_path, "Styled", "D3") {
        Some(Ok(state)) => assert_eq!(
            state,
            "top=medium:FF000000;right=medium:FF000000;bottom=double:FFFF0000;left=medium:FF000000;h=;v="
        ),
        Some(Err(stderr)) => panic!("openpyxl failed on the bordered export: {stderr}"),
        None => eprintln!("openpyxl unavailable; skipping border check"),
    }
    match openpyxl_cell_style(&export_path, "Styled", "D3") {
        Some(Ok(style)) => assert!(
            style.contains("FFF2CC"),
            "bordered cell keeps its original fill: {style}"
        ),
        Some(Err(stderr)) => panic!("openpyxl failed on the bordered export: {stderr}"),
        None => {}
    }
    match openpyxl_border_align(&export_path, "Styled", "C2") {
        Some(Ok(state)) => assert_eq!(state, "top=;right=;bottom=;left=;h=center;v=center"),
        Some(Err(stderr)) => panic!("openpyxl failed on the aligned export: {stderr}"),
        None => {}
    }
    match openpyxl_cell_style(&export_path, "Styled", "C2") {
        Some(Ok(style)) => assert_eq!(style, "bold=False;font=;fill=;numfmt=$#,##0.00"),
        Some(Err(stderr)) => panic!("openpyxl failed on the aligned export: {stderr}"),
        None => {}
    }
}

/// Slice-2 golden: borders and alignment survive the REBUILT export too
/// (no source package, rust_xlsxwriter Format path), bordered empty cells
/// included.
#[test]
fn rebuilt_export_carries_borders_and_alignment() {
    ensure_db_initialized();
    let dir = tempfile::tempdir().unwrap();
    let created = create_model(
        &dir.path().join("duckdb"),
        SpreadsheetModelCreateInput {
            project_id: None,
            session_id: None,
            title: "Rebuilt borders".to_string(),
            source_path: None,
            format: "xlsx".to_string(),
            sheets: vec![SpreadsheetModelSheetInput {
                name: "Model".to_string(),
                rows: vec![
                    vec!["Revenue".to_string(), "100".to_string()],
                    vec!["Growth".to_string(), "0.08".to_string()],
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
    .expect("materialize model");
    let model_id = created.model_id;

    apply_ops(
        &model_id,
        vec![style_op(
            "Model",
            vec![
                // Two entries merge edge-wise: thin box, double red bottom.
                border_align_edit("B1", Some(("outline", "thin", None)), None),
                border_align_edit("B1", Some(("bottom", "double", Some("#FF0000"))), None),
                border_align_edit("A2", None, Some((Some("center"), Some("middle")))),
                // Bordered EMPTY cell: must export as a blank with the box.
                border_align_edit("D5", Some(("outline", "medium", None)), None),
            ],
        )],
    );

    let export_path = dir.path().join("rebuilt_borders_export.xlsx");
    let (_, message) = export_model(&model_id, &export_path);
    assert!(
        message.contains("Rebuilt workbook"),
        "no source package means the rebuilt path: {message}"
    );

    match openpyxl_border_align(&export_path, "Model", "B1") {
        Some(Ok(state)) => assert_eq!(
            state,
            "top=thin:FF000000;right=thin:FF000000;bottom=double:FFFF0000;left=thin:FF000000;h=;v="
        ),
        Some(Err(stderr)) => panic!("openpyxl failed on the rebuilt export: {stderr}"),
        None => {
            // Fall back to raw XML: the double red bottom and the centered
            // alignment must be present.
            let styles = zip_entry_text(&export_path, "xl/styles.xml");
            assert!(styles.contains("double"), "{styles}");
            assert!(styles.contains("FFFF0000"), "{styles}");
            assert!(styles.contains(r#"horizontal="center""#), "{styles}");
            eprintln!("openpyxl unavailable; skipping border checks");
        }
    }
    match openpyxl_border_align(&export_path, "Model", "A2") {
        Some(Ok(state)) => assert_eq!(state, "top=;right=;bottom=;left=;h=center;v=center"),
        Some(Err(stderr)) => panic!("openpyxl failed on the rebuilt export: {stderr}"),
        None => {}
    }
    match openpyxl_border_align(&export_path, "Model", "D5") {
        Some(Ok(state)) => assert_eq!(
            state,
            "top=medium:FF000000;right=medium:FF000000;bottom=medium:FF000000;left=medium:FF000000;h=;v="
        ),
        Some(Err(stderr)) => panic!("openpyxl failed on the rebuilt export: {stderr}"),
        None => {}
    }
}

/// Track D golden: cell styles survive the REBUILT export too (no source
/// package, rust_xlsxwriter Format path), styled empty cells included.
#[test]
fn rebuilt_export_carries_cell_styles() {
    ensure_db_initialized();
    let dir = tempfile::tempdir().unwrap();
    let created = create_model(
        &dir.path().join("duckdb"),
        SpreadsheetModelCreateInput {
            project_id: None,
            session_id: None,
            title: "Rebuilt styles".to_string(),
            source_path: None,
            format: "xlsx".to_string(),
            sheets: vec![SpreadsheetModelSheetInput {
                name: "Model".to_string(),
                rows: vec![
                    vec!["Revenue".to_string(), "100".to_string()],
                    vec!["Growth".to_string(), "0.08".to_string()],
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
    .expect("materialize model");
    let model_id = created.model_id;

    apply_ops(
        &model_id,
        vec![style_op(
            "Model",
            vec![
                style_edit("B1", Some("#0000FF"), Some(true), None),
                // Styled EMPTY cell: must export as a blank with the fill.
                style_edit("D5", None, None, Some("#FFF2CC")),
            ],
        )],
    );

    let export_path = dir.path().join("rebuilt_styles_export.xlsx");
    let (_, message) = export_model(&model_id, &export_path);
    assert!(
        message.contains("Rebuilt workbook"),
        "no source package means the rebuilt path: {message}"
    );

    match openpyxl_cell_style(&export_path, "Model", "B1") {
        Some(Ok(style)) => assert_eq!(style, "bold=True;font=FF0000FF;fill=;numfmt="),
        Some(Err(stderr)) => panic!("openpyxl failed on the rebuilt export: {stderr}"),
        None => {
            // Fall back to raw XML: font color and fill must be present.
            let styles = zip_entry_text(&export_path, "xl/styles.xml");
            assert!(styles.contains("FF0000FF"), "{styles}");
            assert!(styles.contains("FFFFF2CC"), "{styles}");
        }
    }
    match openpyxl_cell_style(&export_path, "Model", "D5") {
        Some(Ok(style)) => assert_eq!(style, "bold=False;font=;fill=FFFFF2CC;numfmt="),
        Some(Err(stderr)) => panic!("openpyxl failed on the rebuilt export: {stderr}"),
        None => {}
    }
}

/// Track D golden: deleting a styled band and undoing the delete restores
/// the styles exactly, and the restored styles survive the surgery export
/// at their original positions.
#[test]
fn zip_surgery_row_delete_undo_restores_styles() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = write_formats_fixture(dir.path());
    let (_, model_id) = import_model(&fixture, dir.path(), "styles_delete_undo");

    apply_ops(
        &model_id,
        vec![style_op(
            "Formats",
            vec![
                style_edit("D2", Some("#008000"), None, None),
                style_edit("D4", None, Some(true), Some("#FFF2CC")),
            ],
        )],
    );
    // Delete the row holding D2's style (D4's shifts up), then undo.
    apply_ops(
        &model_id,
        vec![SpreadsheetModelOperation::DeleteRows {
            sheet_name: "Formats".to_string(),
            row: 2,
            count: 1,
        }],
    );
    undo(&model_id).expect("undo the row delete");

    let export_path = dir.path().join("styles_delete_undo_export.xlsx");
    let (_, message) = export_model(&model_id, &export_path);
    assert!(
        message.contains("Lossless in-place export"),
        "undo of a structural edit must keep the surgery path: {message}"
    );

    let exported_sheet = zip_entry_text(&export_path, "xl/worksheets/sheet1.xml");
    assert!(
        cell_style_attr(&exported_sheet, "D2").is_some(),
        "the deleted band's style must be back on D2"
    );
    assert!(
        cell_style_attr(&exported_sheet, "D4").is_some(),
        "the shifted style must be back on D4"
    );
    match openpyxl_cell_style(&export_path, "Formats", "D2") {
        Some(Ok(style)) => assert_eq!(style, "bold=False;font=FF008000;fill=;numfmt="),
        Some(Err(stderr)) => panic!("openpyxl failed on the restored export: {stderr}"),
        None => eprintln!("openpyxl unavailable; skipping style check"),
    }
    match openpyxl_cell_style(&export_path, "Formats", "D4") {
        Some(Ok(style)) => assert_eq!(style, "bold=True;font=;fill=FFFFF2CC;numfmt="),
        Some(Err(stderr)) => panic!("openpyxl failed on the restored export: {stderr}"),
        None => {}
    }
}

/// Column widths set through the op ledger land in the exported `<cols>`:
/// the resized column gets a model-width entry (customWidth) while the
/// untouched fixture ranges survive with their original width.
#[test]
fn zip_surgery_carries_model_column_widths() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = write_formats_fixture(dir.path());
    let (_, model_id) = import_model(&fixture, dir.path(), "model_column_widths");

    // Resize column C on "Formats" to 145 px through the real op path.
    // The fixture's own widths live on columns A (30) and B (18).
    apply_operations(
        &model_id,
        "user",
        vec![SpreadsheetModelOperation::SetColumnWidth {
            sheet_name: "Formats".to_string(),
            col: 3,
            width: 145.0,
        }],
    )
    .expect("apply column width");

    let export_path = dir.path().join("model_column_widths_export.xlsx");
    let (_, message) = export_model(&model_id, &export_path);
    assert!(
        message.contains("Lossless in-place export"),
        "expected the surgery path: {message}"
    );

    let exported_sheet = zip_entry_text(&export_path, "xl/worksheets/sheet1.xml");
    // 145 px -> Excel width (145 - 5) / 7 = 20.
    assert!(
        exported_sheet.contains(r#"<col min="3" max="3" width="20" customWidth="1"/>"#),
        "the model width must land in <cols>: {exported_sheet}"
    );
    // The fixture's original widths survive (as split single-column ranges
    // or verbatim ranges, still customWidth with their original values).
    let fixture_sheet = zip_entry_text(&fixture, "xl/worksheets/sheet1.xml");
    for original in ["width=\"30", "width=\"18"] {
        assert!(
            fixture_sheet.contains(original),
            "fixture must carry {original}"
        );
        assert!(
            exported_sheet.contains(original),
            "original column width {original} must survive the width patch: {exported_sheet}"
        );
    }
    // The untouched second sheet has no model widths and no <cols> — its
    // part must not grow one.
    let traps_sheet = zip_entry_text(&export_path, "xl/worksheets/sheet2.xml");
    assert!(
        !traps_sheet.contains("<cols>"),
        "sheets without model widths must not gain a cols element"
    );
}

/// SURGERY V2, gap 1 (structural remap): styles, widths, and row heights
/// mapped by ORIGINAL position must land at their SHIFTED positions after
/// insert_cols/insert_rows, with untouched parts byte-identical and model
/// row heights overriding the original ht attribute.
#[test]
fn zip_surgery_remaps_styles_widths_and_heights_after_structural_edits() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = write_striped_fixture(dir.path());
    let (_, model_id) = import_model(&fixture, dir.path(), "striped_styles");

    // One column inserted before A, two rows inserted before row 1, and a
    // model-set height on the (new) first row. Original A2/B2/C2 -> B4/C4/D4.
    apply_ops(
        &model_id,
        vec![
            SpreadsheetModelOperation::InsertCols {
                sheet_name: "Grid".to_string(),
                col: 1,
                count: 1,
            },
            SpreadsheetModelOperation::InsertRows {
                sheet_name: "Grid".to_string(),
                row: 1,
                count: 2,
            },
            SpreadsheetModelOperation::SetRowHeight {
                sheet_name: "Grid".to_string(),
                row: 1,
                height: 56.0,
            },
        ],
    );

    let export_path = dir.path().join("striped_styles_export.xlsx");
    let (_, message) = export_model(&model_id, &export_path);
    assert!(
        message.contains("Lossless in-place export"),
        "structural edits must stay on the surgery path: {message}"
    );

    let fixture_sheet = zip_entry_text(&fixture, "xl/worksheets/sheet1.xml");
    let exported_sheet = zip_entry_text(&export_path, "xl/worksheets/sheet1.xml");

    // Each column's distinct style follows its cells to the shifted ref.
    for (original_ref, shifted_ref) in [("A2", "B4"), ("B2", "C4"), ("C2", "D4")] {
        let original_style = cell_style_attr(&fixture_sheet, original_ref)
            .unwrap_or_else(|| panic!("fixture cell {original_ref} has a style"));
        let shifted_style = cell_style_attr(&exported_sheet, shifted_ref)
            .unwrap_or_else(|| panic!("exported cell {shifted_ref} has a style"));
        assert_eq!(
            original_style, shifted_style,
            "style of {original_ref} must move to {shifted_ref}: {exported_sheet}"
        );
    }
    // Values moved with their styles, keeping the package's own integral
    // text form (engine read-back must not re-type 7 as 7.0).
    assert!(
        exported_sheet.contains(r#"<c r="D4" s="#) && exported_sheet.contains("<v>7</v>"),
        "the filled cell's value must sit at D4: {exported_sheet}"
    );

    // The fixture's <cols> ranges shift right by the inserted column.
    for shifted in [
        r#"<col min="2" max="2" width="30"#,
        r#"<col min="3" max="3" width="18"#,
    ] {
        assert!(
            exported_sheet.contains(shifted),
            "column widths must land at their shifted columns ({shifted}): {exported_sheet}"
        );
    }

    // The original custom row height (row 2, ht=30) lands on row 4; the
    // model-set height (56 px = 28 pt) lands on row 1 — merged attributes,
    // no duplicated ht.
    assert!(
        exported_sheet.contains(r#"<row r="4" ht="30" customHeight="1">"#),
        "the original row height must shift to row 4: {exported_sheet}"
    );
    assert!(
        exported_sheet.contains(r#"<row r="1" ht="28" customHeight="1">"#),
        "the model row height must land on row 1: {exported_sheet}"
    );

    // No format was edited: the styles part is untouched, byte for byte.
    assert_eq!(
        zip_entry_text(&fixture, "xl/styles.xml"),
        zip_entry_text(&export_path, "xl/styles.xml"),
        "styles.xml must stay byte-identical across a structural remap"
    );
}

/// SURGERY V2, gap 1 (undo batches): undo appends its own ledger batch, so
/// replaying every batch in sequence returns the mapping to identity and the
/// export matches the untouched-package shape again.
#[test]
fn zip_surgery_undo_of_structural_edit_restores_original_positions() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = write_formats_fixture(dir.path());
    let (_, model_id) = import_model(&fixture, dir.path(), "undo_structural");

    apply_ops(
        &model_id,
        vec![SpreadsheetModelOperation::InsertRows {
            sheet_name: "Formats".to_string(),
            row: 1,
            count: 2,
        }],
    );
    undo(&model_id).expect("undo the structural batch");

    let export_path = dir.path().join("undo_structural_export.xlsx");
    let (_, message) = export_model(&model_id, &export_path);
    assert!(
        message.contains("Lossless in-place export"),
        "expected the surgery path: {message}"
    );

    let fixture_sheet = zip_entry_text(&fixture, "xl/worksheets/sheet1.xml");
    let exported_sheet = zip_entry_text(&export_path, "xl/worksheets/sheet1.xml");
    // The mapping is identity again: the <cols> block survives verbatim and
    // styles sit at their original refs.
    let fixture_cols = {
        let start = fixture_sheet.find("<cols>").expect("fixture cols block");
        let end = fixture_sheet.find("</cols>").unwrap() + "</cols>".len();
        &fixture_sheet[start..end]
    };
    assert!(
        exported_sheet.contains(fixture_cols),
        "after undo the <cols> block must be verbatim again: {exported_sheet}"
    );
    for cell_ref in ["B2", "B3"] {
        assert_eq!(
            cell_style_attr(&fixture_sheet, cell_ref),
            cell_style_attr(&exported_sheet, cell_ref),
            "after undo cell {cell_ref} must keep its original style index"
        );
    }
}

/// SURGERY V2, round 7 (undo of DELETE): an undone row delete must restore
/// the band's original styles and row attributes, not just its values. The
/// ledger pair cancels — replaying the undo as a plain insert would leave
/// the restored rows with no original counterpart, silently dropping their
/// `s=` indices while the export still claimed to be lossless.
#[test]
fn zip_surgery_undo_of_row_delete_restores_band_styles_and_attrs() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = write_striped_fixture(dir.path());
    let (original, model_id) = import_model(&fixture, dir.path(), "undo_row_delete");

    // Delete the styled band (rows 1..=2: headers plus the percent/parens/
    // fill row with the custom height), then undo it.
    apply_ops(
        &model_id,
        vec![SpreadsheetModelOperation::DeleteRows {
            sheet_name: "Grid".to_string(),
            row: 1,
            count: 2,
        }],
    );
    undo(&model_id).expect("undo the row delete");

    let export_path = dir.path().join("undo_row_delete_export.xlsx");
    let (reimported, message) = export_model(&model_id, &export_path);
    assert!(
        message.contains("Lossless in-place export"),
        "expected the surgery path: {message}"
    );
    assert_sheets_semantically_equal(&original.sheets, &reimported.sheets, "undo_row_delete");

    let fixture_sheet = zip_entry_text(&fixture, "xl/worksheets/sheet1.xml");
    let exported_sheet = zip_entry_text(&export_path, "xl/worksheets/sheet1.xml");
    // Each restored cell keeps its exact original style index.
    for cell_ref in ["A2", "B2", "C2"] {
        let fixture_style = cell_style_attr(&fixture_sheet, cell_ref)
            .unwrap_or_else(|| panic!("fixture cell {cell_ref} has a style"));
        let exported_style = cell_style_attr(&exported_sheet, cell_ref);
        assert_eq!(
            Some(fixture_style),
            exported_style,
            "restored cell {cell_ref} must keep its original style index: {exported_sheet}"
        );
    }
    // The restored band's row attributes (custom height) survive.
    assert!(
        exported_sheet.contains(r#"<row r="2" ht="30" customHeight="1">"#),
        "the restored row must keep its height attributes: {exported_sheet}"
    );
    // The mapping is identity again: <cols> survives verbatim.
    let fixture_cols = {
        let start = fixture_sheet.find("<cols>").expect("fixture cols block");
        let end = fixture_sheet.find("</cols>").unwrap() + "</cols>".len();
        &fixture_sheet[start..end]
    };
    assert!(
        exported_sheet.contains(fixture_cols),
        "after undo the <cols> block must be verbatim again: {exported_sheet}"
    );
}

/// SURGERY V2, round 7 (cancellation composes): an earlier structural edit
/// that stays live must keep applying after a later delete is undone — the
/// cancellation removes exactly the delete+undo pair.
#[test]
fn zip_surgery_undone_delete_keeps_surviving_structural_edits() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = write_striped_fixture(dir.path());
    let (_, model_id) = import_model(&fixture, dir.path(), "undo_delete_with_survivor");

    // Insert a column before A (stays live), delete the styled rows, undo
    // the delete. Net: only the column insert applies.
    apply_ops(
        &model_id,
        vec![SpreadsheetModelOperation::InsertCols {
            sheet_name: "Grid".to_string(),
            col: 1,
            count: 1,
        }],
    );
    apply_ops(
        &model_id,
        vec![SpreadsheetModelOperation::DeleteRows {
            sheet_name: "Grid".to_string(),
            row: 1,
            count: 2,
        }],
    );
    undo(&model_id).expect("undo the row delete");

    let export_path = dir.path().join("undo_delete_with_survivor_export.xlsx");
    let (_, message) = export_model(&model_id, &export_path);
    assert!(
        message.contains("Lossless in-place export"),
        "expected the surgery path: {message}"
    );

    let fixture_sheet = zip_entry_text(&fixture, "xl/worksheets/sheet1.xml");
    let exported_sheet = zip_entry_text(&export_path, "xl/worksheets/sheet1.xml");
    // Rows are back where they started; columns are shifted by the
    // surviving insert: A2/B2/C2 -> B2/C2/D2 with their original styles.
    for (original_ref, shifted_ref) in [("A2", "B2"), ("B2", "C2"), ("C2", "D2")] {
        let original_style = cell_style_attr(&fixture_sheet, original_ref)
            .unwrap_or_else(|| panic!("fixture cell {original_ref} has a style"));
        let shifted_style = cell_style_attr(&exported_sheet, shifted_ref);
        assert_eq!(
            Some(original_style),
            shifted_style,
            "style of {original_ref} must land at {shifted_ref}: {exported_sheet}"
        );
    }
    assert!(
        exported_sheet.contains(r#"<row r="2" ht="30" customHeight="1">"#),
        "the restored row keeps its height at its original row: {exported_sheet}"
    );
    // The fixture's column widths shifted right by one.
    for shifted in [
        r#"<col min="2" max="2" width="30"#,
        r#"<col min="3" max="3" width="18"#,
    ] {
        assert!(
            exported_sheet.contains(shifted),
            "column widths must land at their shifted columns ({shifted}): {exported_sheet}"
        );
    }
}

/// SURGERY V2, round 7 (redo): redoing an undone delete re-disables the
/// band — its styles must be gone from the export again, and a second undo
/// brings them back.
#[test]
fn zip_surgery_redo_of_row_delete_removes_the_band_again() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = write_striped_fixture(dir.path());
    let (_, model_id) = import_model(&fixture, dir.path(), "redo_row_delete");

    // Delete the styled row 2, undo, redo: the delete is live again.
    apply_ops(
        &model_id,
        vec![SpreadsheetModelOperation::DeleteRows {
            sheet_name: "Grid".to_string(),
            row: 2,
            count: 1,
        }],
    );
    undo(&model_id).expect("undo the row delete");
    redo(&model_id).expect("redo the row delete");

    let export_path = dir.path().join("redo_row_delete_export.xlsx");
    let (reimported, message) = export_model(&model_id, &export_path);
    assert!(
        message.contains("Lossless in-place export"),
        "expected the surgery path: {message}"
    );

    let exported_sheet = zip_entry_text(&export_path, "xl/worksheets/sheet1.xml");
    assert!(
        !exported_sheet.contains(r#"<row r="2""#),
        "the redone delete must remove row 2 (values, styles, and height): {exported_sheet}"
    );
    assert!(
        !exported_sheet.contains("ht=\"30\""),
        "the deleted row's height attribute must be gone: {exported_sheet}"
    );
    assert_eq!(
        reimported.sheets[0].rows.len(),
        1,
        "only the header row survives the redone delete"
    );

    // Undoing the redo cancels the delete again: styles return.
    undo(&model_id).expect("undo the redo");
    let export_path = dir.path().join("redo_then_undo_export.xlsx");
    let (_, message) = export_model(&model_id, &export_path);
    assert!(message.contains("Lossless in-place export"), "{message}");
    let fixture_sheet = zip_entry_text(&fixture, "xl/worksheets/sheet1.xml");
    let exported_sheet = zip_entry_text(&export_path, "xl/worksheets/sheet1.xml");
    for cell_ref in ["A2", "B2", "C2"] {
        assert_eq!(
            cell_style_attr(&fixture_sheet, cell_ref),
            cell_style_attr(&exported_sheet, cell_ref),
            "after undoing the redo, {cell_ref} must carry its original style"
        );
    }
}

/// SURGERY V2, gap 2 (added sheets): adding a sheet no longer abandons the
/// surgery path — the new sheet gets a generated part wired into
/// workbook.xml, the rels, and the content types, while original parts stay
/// untouched.
#[test]
fn zip_surgery_wires_added_sheets_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = write_multi_sheet_fixture(dir.path());
    let (_, model_id) = import_model(&fixture, dir.path(), "added_sheet");

    apply_ops(
        &model_id,
        vec![
            SpreadsheetModelOperation::AddSheet {
                name: "Scratch".to_string(),
                index: None,
            },
            SpreadsheetModelOperation::SetCells {
                sheet_name: "Scratch".to_string(),
                cells: vec![
                    SpreadsheetCellEdit {
                        cached_value_type: None,
                        cell_ref: "A1".to_string(),
                        value: Some(json!("Note")),
                        formula: None,
                        number_format: None,
                    },
                    SpreadsheetCellEdit {
                        cached_value_type: None,
                        cell_ref: "B1".to_string(),
                        value: None,
                        formula: Some("=Inputs!B2*2".to_string()),
                        number_format: None,
                    },
                ],
            },
        ],
    );

    let export_path = dir.path().join("added_sheet_export.xlsx");
    let (reimported, message) = export_model(&model_id, &export_path);
    assert!(
        message.contains("Lossless in-place export"),
        "an added sheet must stay on the surgery path: {message}"
    );

    // All three wiring entries exist for the generated part.
    let workbook = zip_entry_text(&export_path, "xl/workbook.xml");
    assert!(
        workbook.contains(r#"name="Scratch""#),
        "workbook.xml must declare the added sheet: {workbook}"
    );
    let content_types = zip_entry_text(&export_path, "[Content_Types].xml");
    assert!(
        content_types.contains(r#"PartName="/xl/worksheets/sheet3.xml""#),
        "the added sheet part needs a content-type override: {content_types}"
    );
    let rels = zip_entry_text(&export_path, "xl/_rels/workbook.xml.rels");
    assert!(
        rels.contains(r#"Target="worksheets/sheet3.xml""#),
        "the added sheet part needs a workbook relationship: {rels}"
    );
    let new_sheet = zip_entry_text(&export_path, "xl/worksheets/sheet3.xml");
    assert!(
        new_sheet.contains("<f>Inputs!B2*2</f>"),
        "the added sheet must carry its formula: {new_sheet}"
    );

    // Original untouched fidelity survives: styles byte-identical, the
    // original sheets still semantically intact after re-import.
    assert_eq!(
        zip_entry_text(&fixture, "xl/styles.xml"),
        zip_entry_text(&export_path, "xl/styles.xml"),
        "styles.xml must stay byte-identical when only a sheet was added"
    );
    let names: Vec<&str> = reimported
        .sheets
        .iter()
        .map(|sheet| sheet.name.as_str())
        .collect();
    assert_eq!(names, ["Inputs", "Summary", "Scratch"]);
    assert_eq!(cell_at(&reimported.sheets[2], 0, 0), "Note");

    match openpyxl_keep_vba_check(&export_path) {
        Some(Ok(())) => {}
        Some(Err(stderr)) => panic!("openpyxl failed to load the added-sheet export: {stderr}"),
        None => eprintln!("openpyxl unavailable; skipping load check"),
    }
}

/// SURGERY V2, gap 2 (renames): a renamed sheet keeps its original part —
/// only the workbook.xml name attribute changes, matched by ledger position,
/// never by name.
#[test]
fn zip_surgery_renames_sheets_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = write_multi_sheet_fixture(dir.path());
    let (original, model_id) = import_model(&fixture, dir.path(), "renamed_sheet");

    apply_ops(
        &model_id,
        vec![SpreadsheetModelOperation::RenameSheet {
            old: "Inputs".to_string(),
            new: "Assumptions & Facts".to_string(),
        }],
    );

    let export_path = dir.path().join("renamed_sheet_export.xlsx");
    let (reimported, message) = export_model(&model_id, &export_path);
    assert!(
        message.contains("Lossless in-place export"),
        "a rename must stay on the surgery path: {message}"
    );

    let workbook = zip_entry_text(&export_path, "xl/workbook.xml");
    assert!(
        workbook.contains(r#"name="Assumptions &amp; Facts""#),
        "workbook.xml must carry the escaped new name: {workbook}"
    );
    assert!(
        !workbook.contains(r#"name="Inputs""#),
        "the old name must be gone: {workbook}"
    );
    let names: Vec<&str> = reimported
        .sheets
        .iter()
        .map(|sheet| sheet.name.as_str())
        .collect();
    assert_eq!(names, ["Assumptions & Facts", "Summary"]);
    // The renamed sheet's cells survive at their original positions.
    assert_eq!(cell_at(&reimported.sheets[0], 1, 0), "Revenue");
    assert_eq!(
        cell_at(&reimported.sheets[0], 1, 1),
        cell_at(&original.sheets[0], 1, 1)
    );
}

/// SURGERY V2, gap 2 (deletes): a deleted sheet loses its part and all
/// three wiring entries; the remaining sheets are untouched.
#[test]
fn zip_surgery_deletes_sheets_and_cleans_wiring() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = write_offset_grid_fixture(dir.path());
    let (_, model_id) = import_model(&fixture, dir.path(), "deleted_sheet");

    apply_ops(
        &model_id,
        vec![SpreadsheetModelOperation::DeleteSheet {
            name: "Gamma".to_string(),
        }],
    );

    let export_path = dir.path().join("deleted_sheet_export.xlsx");
    let (reimported, message) = export_model(&model_id, &export_path);
    assert!(
        message.contains("Lossless in-place export"),
        "a sheet delete must stay on the surgery path: {message}"
    );

    let file = std::fs::File::open(&export_path).unwrap();
    let mut archive = zip::ZipArchive::new(file).unwrap();
    assert!(
        archive.by_name("xl/worksheets/sheet3.xml").is_err(),
        "the deleted sheet part must be gone from the package"
    );
    drop(archive);
    let workbook = zip_entry_text(&export_path, "xl/workbook.xml");
    assert!(!workbook.contains("Gamma"), "workbook.xml entry gone");
    let content_types = zip_entry_text(&export_path, "[Content_Types].xml");
    assert!(
        !content_types.contains("/xl/worksheets/sheet3.xml"),
        "content-type override gone: {content_types}"
    );
    let rels = zip_entry_text(&export_path, "xl/_rels/workbook.xml.rels");
    assert!(
        !rels.contains("worksheets/sheet3.xml"),
        "workbook relationship gone: {rels}"
    );

    let names: Vec<&str> = reimported
        .sheets
        .iter()
        .map(|sheet| sheet.name.as_str())
        .collect();
    assert_eq!(names, ["Alpha", "Beta"]);
    // The surviving off-A1 grid keeps its anchor and cross-sheet formula.
    assert_eq!(reimported.sheets[1].start_row, Some(2));
    assert_eq!(
        reimported.sheets[1].formulas.get("C2"),
        Some(&"=SUM(Alpha!B4:C4)".to_string())
    );

    match openpyxl_keep_vba_check(&export_path) {
        Some(Ok(())) => {}
        Some(Err(stderr)) => panic!("openpyxl failed to load the deleted-sheet export: {stderr}"),
        None => eprintln!("openpyxl unavailable; skipping load check"),
    }
}

/// SURGERY V2, both gaps at once: rename + add + structural edits in one
/// model still export via surgery, in the model's canonical sheet order.
#[test]
fn zip_surgery_combines_structural_and_sheet_set_changes() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = write_multi_sheet_fixture(dir.path());
    let (_, model_id) = import_model(&fixture, dir.path(), "combined_changes");

    apply_ops(
        &model_id,
        vec![
            SpreadsheetModelOperation::RenameSheet {
                old: "Summary".to_string(),
                new: "Outputs".to_string(),
            },
            SpreadsheetModelOperation::AddSheet {
                name: "Notes".to_string(),
                index: None,
            },
            SpreadsheetModelOperation::InsertRows {
                sheet_name: "Inputs".to_string(),
                row: 1,
                count: 1,
            },
        ],
    );
    edit_cell(&model_id, "Notes", "A1", json!("hello"));

    let export_path = dir.path().join("combined_changes_export.xlsx");
    let (reimported, message) = export_model(&model_id, &export_path);
    assert!(
        message.contains("Lossless in-place export"),
        "combined changes must stay on the surgery path: {message}"
    );

    let names: Vec<&str> = reimported
        .sheets
        .iter()
        .map(|sheet| sheet.name.as_str())
        .collect();
    assert_eq!(
        names,
        ["Inputs", "Outputs", "Notes"],
        "workbook.xml must list sheets in the model's canonical order"
    );
    // The inserted row shifted the Inputs grid down by one.
    let exported_sheet = zip_entry_text(&export_path, "xl/worksheets/sheet1.xml");
    assert!(
        exported_sheet.contains(r#"<c r="B3""#) && exported_sheet.contains("<v>1250</v>"),
        "Inputs!B2 must have moved to B3: {exported_sheet}"
    );
    assert_eq!(cell_at(&reimported.sheets[2], 0, 0), "hello");
}

/// Three-sheet workbook whose MIDDLE sheet is empty: import skips it, so it
/// exists only in the package — a ghost the surgery must carry through.
/// Workbook whose Alpha!B2 holds a formula IronCalc cannot parse — mixed-
/// quote cross-sheet range endpoints, the donated-corpus class — with its
/// Excel-cached result, plus a parseable dependent poisoned by it.
fn write_unparseable_formula_fixture(dir: &Path) -> PathBuf {
    let path = dir.join("unparseable_formula.xlsx");
    let mut workbook = Workbook::new();
    let alpha = workbook.add_worksheet();
    alpha.set_name("Alpha").unwrap();
    alpha.write_string(0, 0, "Segment").unwrap();
    alpha.write_number(1, 0, 3.0).unwrap();
    alpha
        .write_formula(
            1,
            1,
            Formula::new("=SUM('Alpha'!A1:Beta!A1)").set_result("8"),
        )
        .unwrap();
    alpha
        .write_formula(2, 1, Formula::new("=B2*2").set_result("16"))
        .unwrap();
    alpha
        .write_formula(
            1,
            2,
            Formula::new("=SUM('Alpha'!A1:Beta!A1)&\"\"").set_result("8"),
        )
        .unwrap();
    let beta = workbook.add_worksheet();
    beta.set_name("Beta").unwrap();
    beta.write_number(0, 0, 4.0).unwrap();
    workbook.save(&path).unwrap();
    // The writer guesses numeric-looking caches. Explicitly make C2 a
    // text "8" cache beside B2's numeric 8 so export must use source types.
    let mut archive =
        zip::ZipArchive::new(std::io::Cursor::new(std::fs::read(&path).unwrap())).unwrap();
    let mut writer = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).unwrap();
        let name = entry.name().unwrap().into_owned();
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        if name == "xl/worksheets/sheet1.xml" {
            bytes = String::from_utf8(bytes)
                .unwrap()
                .replace("<c r=\"C2\">", "<c r=\"C2\" t=\"str\">")
                .into_bytes();
        }
        writer
            .start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(&bytes).unwrap();
    }
    writer.finish().unwrap();
    path
}

/// SL2 residual gap closed (the shift-aware sequel to the a5999cd
/// hydration-reconcile fix): a structural edit runs the full-diff
/// read-back, and raw engine truth there would overwrite an untouched
/// unparseable-formula cell's committed state with #ERROR! at its SHIFTED
/// address — surgery then degrades the formula to literal shared-string
/// text. The committed cache must survive through the batch's shift map
/// and the formula must stay an `<f>` element at its new position.
#[test]
fn zip_surgery_insert_rows_keeps_unparseable_formulas_as_formulas() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = write_unparseable_formula_fixture(dir.path());
    let (original, model_id) = import_model(&fixture, dir.path(), "unparseable_shift");
    assert_eq!(
        original.sheets[0].formulas.get("B2"),
        Some(&"=SUM('Alpha'!A1:Beta!A1)".to_string()),
        "fixture must import the unparseable formula verbatim"
    );

    apply_ops(
        &model_id,
        vec![
            SpreadsheetModelOperation::InsertRows {
                sheet_name: "Alpha".to_string(),
                row: 1,
                count: 2,
            },
            SpreadsheetModelOperation::SetCell {
                sheet: "Alpha".to_string(),
                cell: "A1".to_string(),
                value: Some(json!("New header")),
                formula: None,
            },
        ],
    );

    let export_path = dir.path().join("unparseable_shift_export.xlsx");
    let (reimported, message) = export_model(&model_id, &export_path);
    assert!(
        message.contains("Lossless in-place export"),
        "export must stay on zip surgery: {message}"
    );

    let sheet_xml = zip_entry_text(&export_path, "xl/worksheets/sheet1.xml");
    assert!(
        !sheet_xml.contains(r#"<c r="B4" t="s""#),
        "the unparseable formula degraded to shared-string text: {sheet_xml}"
    );
    assert!(
        sheet_xml.contains(r#"<c r="B4"><f>SUM(&apos;Alpha&apos;!A1:Beta!A1)</f><v>8</v></c>"#),
        "the unparseable formula must export as an <f> element with its \
         cached value at the shifted address: {sheet_xml}"
    );
    // The poisoned dependent keeps its cached value under the engine's
    // legitimately rewritten (shifted) reference.
    assert!(
        sheet_xml.contains(r#"<c r="B5"><f>B4*2</f><v>16</v></c>"#),
        "the dependent must follow the shift with its cached value: {sheet_xml}"
    );
    assert!(
        sheet_xml.contains(r#"<c r="C4" t="str"><f>SUM(&apos;Alpha&apos;!A1:Beta!A1)&amp;&quot;&quot;</f><v>8</v></c>"#),
        "a retained numeric-looking text cache must keep its exact source type: {sheet_xml}"
    );

    // Re-import: both formulas survive at their shifted addresses.
    let formulas = &reimported.sheets[0].formulas;
    assert_eq!(
        formulas.get("B4"),
        Some(&"=SUM('Alpha'!A1:Beta!A1)".to_string())
    );
    assert_eq!(formulas.get("B5"), Some(&"=B4*2".to_string()));
}

#[test]
fn unavailable_calculation_keeps_later_text_type_instead_of_original_numeric_type() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("cache-type-history.xlsx");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet().set_name("Model").unwrap();
    sheet.write_number(0, 0, 1.0).unwrap();
    sheet
        .write_formula(
            0,
            1,
            Formula::new("=IF(A1=1,8,IF(A1=2,\"8\",_FV(A1)))").set_result("8"),
        )
        .unwrap();
    workbook.save(&source).unwrap();
    let (_, model_id) = import_model(&source, dir.path(), "cache_type_history");
    edit_cell(&model_id, "Model", "A1", json!(2));
    edit_cell(&model_id, "Model", "A1", json!(3));
    let output = dir.path().join("cache-type-history-out.xlsx");
    export_model(&model_id, &output);
    let xml = zip_entry_text(&output, "xl/worksheets/sheet1.xml");
    let b1 = xml
        .split("<c r=\"B1\"")
        .nth(1)
        .unwrap()
        .split("</c>")
        .next()
        .unwrap();
    assert!(
        b1.starts_with(" t=\"str\">"),
        "later text 8 was recast as original numeric 8: {b1}"
    );
    assert!(b1.ends_with("<v>8</v>"), "{b1}");
}

/// Workbook holding an empty-string shared-string cell — `<c t="s">`
/// pointing at an empty `<si/>` — the donated-corpus shape LibreOffice and
/// generator libraries emit for styled blank text. rust_xlsxwriter converts
/// empty strings to blank cells, so the base writes a placeholder string
/// (with a text format, which is what makes import materialize the cell)
/// and the sharedStrings entry is hollowed out afterwards.
fn write_empty_shared_string_fixture(dir: &Path) -> PathBuf {
    let base = dir.join("empty_string_base.xlsx");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet();
    sheet.set_name("Data").unwrap();
    let text = Format::new().set_num_format("@");
    sheet.write_string(0, 0, "Header").unwrap();
    sheet
        .write_string_with_format(1, 0, "GLASSWORK_EMPTY", &text)
        .unwrap();
    sheet.write_string(1, 1, "keep").unwrap();
    sheet.write_number(2, 0, 5.0).unwrap();
    workbook.save(&base).unwrap();

    let path = dir.join("empty_string.xlsx");
    let input = std::fs::File::open(&base).unwrap();
    let mut archive = zip::ZipArchive::new(input).unwrap();
    let output = std::fs::File::create(&path).unwrap();
    let mut writer = zip::ZipWriter::new(output);
    let options = zip::write::SimpleFileOptions::default();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).unwrap();
        let name = entry.name().unwrap().into_owned();
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        if name == "xl/sharedStrings.xml" {
            let xml = String::from_utf8(bytes).unwrap();
            assert!(
                xml.contains("<t>GLASSWORK_EMPTY</t>"),
                "fixture base must intern the placeholder: {xml}"
            );
            // `<t></t>`, not `<t/>`: calamine's shared-string reader skips
            // an `<si>` whose only `<t>` is a self-closing empty element,
            // which would shift every later index in the table.
            bytes = xml
                .replace("<t>GLASSWORK_EMPTY</t>", "<t></t>")
                .into_bytes();
        }
        writer.start_file(name, options).unwrap();
        writer.write_all(&bytes).unwrap();
    }
    writer.finish().unwrap();
    path
}

/// Sibling of the shift-aware formula-pre-image golden above: an
/// empty-string text cell exists only in the projection mirror (it can
/// never hydrate into IronCalc), so the structural full-diff used to read
/// its missing engine cell as a deletion — one row insert silently dropped
/// it from the projection and the export. The cell must survive at its
/// shifted address with its type and format intact.
#[test]
fn zip_surgery_insert_rows_keeps_empty_string_text_cells() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = write_empty_shared_string_fixture(dir.path());
    let (original, model_id) = import_model(&fixture, dir.path(), "empty_string_shift");
    assert_eq!(
        original.sheets[0].rows[1],
        vec!["".to_string(), "keep".to_string()],
        "the hollowed shared string must import as an empty-string cell"
    );
    assert_eq!(
        original.sheets[0].number_formats.get("A2"),
        Some(&"@".to_string()),
        "the text format must ride the import (it makes A2 materialize)"
    );

    apply_ops(
        &model_id,
        vec![SpreadsheetModelOperation::InsertRows {
            sheet_name: "Data".to_string(),
            row: 2,
            count: 2,
        }],
    );

    let export_path = dir.path().join("empty_string_shift_export.xlsx");
    let (reimported, message) = export_model(&model_id, &export_path);
    assert!(
        message.contains("Lossless in-place export"),
        "export must stay on zip surgery: {message}"
    );

    let sheet_xml = zip_entry_text(&export_path, "xl/worksheets/sheet1.xml");
    let start = sheet_xml.find(r#"<c r="A4""#).unwrap_or_else(|| {
        panic!("the empty-string cell must survive at its shifted address: {sheet_xml}")
    });
    let element_end = start + sheet_xml[start..].find('>').unwrap();
    let element = &sheet_xml[start..=element_end];
    assert!(
        element.contains(r#"t="s""#),
        "A4 must stay a shared-string text cell, not a blank: {element}"
    );

    // Re-import: the exported cell materializes again as empty-string text
    // with its format, at the shifted address.
    assert_eq!(
        reimported.sheets[0].rows[3],
        vec!["".to_string(), "keep".to_string()]
    );
    assert_eq!(
        reimported.sheets[0].number_formats.get("A4"),
        Some(&"@".to_string())
    );
    assert_eq!(cell_at(&reimported.sheets[0], 4, 0), "5");
}

fn write_empty_middle_fixture(dir: &Path) -> PathBuf {
    let path = dir.join("empty_middle.xlsx");
    let mut workbook = Workbook::new();
    let data = workbook.add_worksheet();
    data.set_name("Data").unwrap();
    data.write_string(0, 0, "Metric").unwrap();
    data.write_number(0, 1, 7.0).unwrap();
    workbook.add_worksheet().set_name("Blank").unwrap();
    let more = workbook.add_worksheet();
    more.set_name("More").unwrap();
    more.write_string(0, 0, "Note").unwrap();
    workbook.save(&path).unwrap();
    path
}

/// GHOST SHEETS, the user-reported round trip: GlassWork's own rebuilt
/// exports append hidden provenance sheets ("GlassWork Sources", "GlassWork
/// Model Metadata") that import deliberately skips, so the model tracks
/// fewer sheets than the package declares. Surgery must pass those parts
/// through as ghosts instead of falling back to the rebuild — the fallback
/// silently dropped the original's formatting on EVERY re-imported
/// GlassWork export.
#[test]
fn reimported_glasswork_export_stays_on_surgery_path_with_ghost_sheets() {
    ensure_db_initialized();
    let dir = tempfile::tempdir().unwrap();

    // First life: a model born in GlassWork (no source package) exports via
    // the rebuilt writer, which appends the hidden provenance sheets.
    let created = create_model(
        &dir.path().join("duckdb"),
        SpreadsheetModelCreateInput {
            project_id: None,
            session_id: None,
            title: "ghost_source".to_string(),
            source_path: None,
            format: "xlsx".to_string(),
            sheets: vec![SpreadsheetModelSheetInput {
                name: "Model".to_string(),
                rows: vec![
                    vec!["Metric".to_string(), "Value".to_string()],
                    vec!["Revenue".to_string(), "1250".to_string()],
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
    .expect("materialize the first model");
    let rebuilt_path = dir.path().join("ghost_source_export.xlsx");
    let (_, message) = export_artifact_mode_to_path(
        &rebuilt_path,
        ArtifactModeExportRequest {
            kind: "spreadsheet".to_string(),
            title: "ghost_source".to_string(),
            format: "xlsx".to_string(),
            export_id: None,
            model_id: Some(created.model_id.clone()),
            snapshot_id: None,
            source_path: None,
            sheet_name: None,
            body_text: None,
            columns: Vec::new(),
            rows: Vec::new(),
            confirm_rebuild: false,
            save_in_place: false,
        },
    )
    .expect("export the first model");
    assert!(message.contains("Rebuilt workbook"), "{message}");
    let workbook = zip_entry_text(&rebuilt_path, "xl/workbook.xml");
    assert!(
        workbook.contains(r#"name="GlassWork Sources""#) && workbook.contains(r#"state="hidden""#),
        "the rebuilt export must carry hidden provenance sheets: {workbook}"
    );

    // Second life: re-import THAT export, edit structurally, add a sheet.
    let (_, model_id) = import_model(&rebuilt_path, dir.path(), "ghost_reimport");
    apply_ops(
        &model_id,
        vec![
            SpreadsheetModelOperation::InsertCols {
                sheet_name: "Model".to_string(),
                col: 1,
                count: 1,
            },
            SpreadsheetModelOperation::AddSheet {
                name: "Notes".to_string(),
                index: None,
            },
        ],
    );
    edit_cell(&model_id, "Notes", "A1", json!("hello"));

    let export_path = dir.path().join("ghost_reimport_export.xlsx");
    let (reimported, message) = export_model(&model_id, &export_path);
    assert!(
        message.contains("Lossless in-place export"),
        "a re-imported GlassWork export must stay on the surgery path: {message}"
    );

    // The provenance ghosts survive byte-for-byte, wiring and visibility
    // included...
    for part in ["xl/worksheets/sheet2.xml", "xl/worksheets/sheet3.xml"] {
        assert_eq!(
            zip_entry_bytes(&export_path, part),
            zip_entry_bytes(&rebuilt_path, part),
            "ghost part {part} must survive byte-identical"
        );
    }
    let workbook = zip_entry_text(&export_path, "xl/workbook.xml");
    assert!(
        workbook.contains(r#"name="GlassWork Sources""#) && workbook.contains(r#"state="hidden""#),
        "ghost sheet entries must survive with their state: {workbook}"
    );
    // ...and so do the original formatting parts the rebuild used to drop.
    assert_eq!(
        zip_entry_text(&rebuilt_path, "xl/styles.xml"),
        zip_entry_text(&export_path, "xl/styles.xml"),
        "styles.xml must survive the surgery export byte-identical"
    );
    // The structural edit landed: the grid shifted one column right.
    assert_eq!(reimported.sheets[0].start_column, Some(2));
    assert_eq!(cell_at(&reimported.sheets[0], 0, 0), "Metric");
    // Re-import still skips provenance sheets; the added sheet is wired in.
    let names: Vec<&str> = reimported
        .sheets
        .iter()
        .map(|sheet| sheet.name.as_str())
        .collect();
    assert_eq!(names, ["Model", "Notes"]);

    match openpyxl_keep_vba_check(&export_path) {
        Some(Ok(())) => {}
        Some(Err(stderr)) => panic!("openpyxl failed to load the ghost export: {stderr}"),
        None => eprintln!("openpyxl unavailable; skipping load check"),
    }
}

/// Empty worksheets survive both current imports and older saved models that
/// omitted them. The latter's package-only ghost keeps its original tab
/// position and bytes; a new import now makes that preserved sheet visible.
#[test]
fn zip_surgery_keeps_empty_sheets_in_current_and_legacy_models() {
    for ghosts in [&[][..], &["Blank"][..]] {
        let dir = tempfile::tempdir().unwrap();
        let fixture = write_empty_middle_fixture(dir.path());
        let (_, model_id) =
            import_model_with_legacy_ghosts(&fixture, dir.path(), "empty_middle", ghosts);

        edit_cell(&model_id, "Data", "B1", json!("9"));

        let export_path = dir.path().join("empty_middle_export.xlsx");
        let (reimported, message) = export_model(&model_id, &export_path);
        assert!(
            message.contains("Lossless in-place export"),
            "an empty package sheet must not force the rebuild: {message}"
        );

        if ghosts.is_empty() {
            // Modeled sheets serialize their cell grid. Permit only the empty
            // element spelling change; every other worksheet byte stays exact.
            assert_eq!(
                zip_entry_text(&export_path, "xl/worksheets/sheet2.xml")
                    .replace("<sheetData></sheetData>", "<sheetData/>"),
                zip_entry_text(&fixture, "xl/worksheets/sheet2.xml"),
                "the modeled blank sheet must preserve all XML outside sheetData"
            );
        } else {
            assert_eq!(
                zip_entry_bytes(&export_path, "xl/worksheets/sheet2.xml"),
                zip_entry_bytes(&fixture, "xl/worksheets/sheet2.xml"),
                "the legacy ghost sheet part must survive byte-identical"
            );
        }
        let workbook = zip_entry_text(&export_path, "xl/workbook.xml");
        let blank = workbook
            .find(r#"name="Blank""#)
            .expect("the empty sheet entry survives");
        let more = workbook
            .find(r#"name="More""#)
            .expect("the modeled sheet entry survives");
        assert!(
            blank < more,
            "the ghost entry must keep its mid-package position: {workbook}"
        );
        // Current re-import includes the preserved empty sheet in either case.
        let names: Vec<&str> = reimported
            .sheets
            .iter()
            .map(|sheet| sheet.name.as_str())
            .collect();
        assert_eq!(names, ["Data", "Blank", "More"]);
        assert!(reimported.sheets[1].rows.is_empty());
        assert_eq!(cell_at(&reimported.sheets[0], 0, 1), "9");
    }
}

/// GHOST SHEETS + sheet-set change: adding a sheet while ghosts exist wires
/// the new part after the modeled sheets, the ghost holding its original
/// mid-package position, with rels and content types correct for both.
#[test]
fn zip_surgery_adds_sheets_while_ghosts_exist() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = write_empty_middle_fixture(dir.path());
    let (_, model_id) =
        import_model_with_legacy_ghosts(&fixture, dir.path(), "ghost_add_sheet", &["Blank"]);

    apply_ops(
        &model_id,
        vec![SpreadsheetModelOperation::AddSheet {
            name: "Scratch".to_string(),
            index: None,
        }],
    );
    edit_cell(&model_id, "Scratch", "A1", json!("note"));

    let export_path = dir.path().join("ghost_add_sheet_export.xlsx");
    let (reimported, message) = export_model(&model_id, &export_path);
    assert!(
        message.contains("Lossless in-place export"),
        "adding a sheet with ghosts present must stay on surgery: {message}"
    );

    // Order: modeled sheets in canonical order, the ghost at its original
    // package position between Data and More.
    let workbook = zip_entry_text(&export_path, "xl/workbook.xml");
    let position = |needle: &str| {
        workbook
            .find(needle)
            .unwrap_or_else(|| panic!("{needle} missing from {workbook}"))
    };
    assert!(position(r#"name="Data""#) < position(r#"name="Blank""#));
    assert!(position(r#"name="Blank""#) < position(r#"name="More""#));
    assert!(position(r#"name="More""#) < position(r#"name="Scratch""#));
    // The added sheet is fully wired; the ghost's wiring is untouched.
    let content_types = zip_entry_text(&export_path, "[Content_Types].xml");
    assert!(
        content_types.contains(r#"PartName="/xl/worksheets/sheet4.xml""#),
        "the added sheet needs a content-type override: {content_types}"
    );
    assert!(
        content_types.contains(r#"PartName="/xl/worksheets/sheet2.xml""#),
        "the ghost's content-type override must survive: {content_types}"
    );
    let rels = zip_entry_text(&export_path, "xl/_rels/workbook.xml.rels");
    assert!(
        rels.contains(r#"Target="worksheets/sheet4.xml""#),
        "the added sheet needs a workbook relationship: {rels}"
    );
    assert_eq!(
        zip_entry_bytes(&export_path, "xl/worksheets/sheet2.xml"),
        zip_entry_bytes(&fixture, "xl/worksheets/sheet2.xml"),
        "the ghost part must survive the added-sheet wiring byte-identical"
    );
    let names: Vec<&str> = reimported
        .sheets
        .iter()
        .map(|sheet| sheet.name.as_str())
        .collect();
    assert_eq!(names, ["Data", "Blank", "More", "Scratch"]);
    assert!(reimported.sheets[1].rows.is_empty());
    assert_eq!(cell_at(&reimported.sheets[3], 0, 0), "note");

    match openpyxl_keep_vba_check(&export_path) {
        Some(Ok(())) => {}
        Some(Err(stderr)) => panic!("openpyxl failed to load the ghost+add export: {stderr}"),
        None => eprintln!("openpyxl unavailable; skipping load check"),
    }
}

/// A dummy vbaProject.bin injected into an .xlsm must ride through surgery
/// byte-identical, with its content-type entry intact, and the package must
/// still load under openpyxl's keep_vba mode.
#[test]
fn xlsm_macro_blob_survives_surgery_byte_identical() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = write_macro_fixture(dir.path());
    let (_, model_id) = import_model(&fixture, dir.path(), "macro_fixture");

    edit_cell(&model_id, "Macros", "B1", json!("50"));

    let export_path = dir.path().join("macro_export.xlsm");
    let (reimported, message) = export_model(&model_id, &export_path);
    assert!(
        message.contains("Lossless in-place export"),
        "expected the surgery path: {message}"
    );
    assert_eq!(cell_at(&reimported.sheets[0], 0, 1), "50", "edited cell");

    assert_eq!(
        zip_entry_bytes(&export_path, "xl/vbaProject.bin"),
        DUMMY_VBA,
        "vbaProject.bin must survive byte-identical"
    );
    let content_types = zip_entry_text(&export_path, "[Content_Types].xml");
    assert!(
        content_types.contains("application/vnd.ms-office.vbaProject"),
        "vbaProject content type must survive"
    );
    assert!(
        content_types.contains("macroEnabled"),
        "workbook must stay macro-enabled"
    );

    match openpyxl_keep_vba_check(&export_path) {
        Some(Ok(())) => {}
        Some(Err(stderr)) => panic!("openpyxl keep_vba failed to load the export: {stderr}"),
        None => eprintln!("openpyxl unavailable; skipping keep_vba load check"),
    }
}

/// An embedded PNG (media + drawing parts) must ride through surgery
/// byte-identical.
#[test]
fn image_part_survives_surgery_byte_identical() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = write_image_fixture(dir.path());
    let (_, model_id) = import_model(&fixture, dir.path(), "image_embed");

    edit_cell(&model_id, "Pics", "B2", json!("4"));

    let export_path = dir.path().join("image_embed_export.xlsx");
    let (reimported, message) = export_model(&model_id, &export_path);
    assert!(
        message.contains("Lossless in-place export"),
        "expected the surgery path: {message}"
    );
    assert_eq!(cell_at(&reimported.sheets[0], 1, 1), "4", "edited cell");

    assert_eq!(
        zip_entry_bytes(&export_path, "xl/media/image1.png"),
        zip_entry_bytes(&fixture, "xl/media/image1.png"),
        "embedded PNG must survive byte-identical"
    );
    assert_eq!(
        zip_entry_bytes(&export_path, "xl/drawings/drawing1.xml"),
        zip_entry_bytes(&fixture, "xl/drawings/drawing1.xml"),
        "drawing part must survive byte-identical"
    );
}

/// Guards against the two export defects Excel's repair dialog surfaced:
/// formula cells carrying a provenance fill the user never applied, and
/// error-valued formulas exporting as repair bait (an unparsable `<f>`
/// element, or a valid formula with a bogus cached `0`). Exercises the
/// rebuilt-workbook writer: this model has no source package.
#[test]
fn exported_formulas_and_errors_carry_no_fills_or_repair_bait() {
    ensure_db_initialized();
    let dir = tempfile::tempdir().unwrap();

    let mut formulas = BTreeMap::new();
    formulas.insert("B4".to_string(), "=B2/B3".to_string()); // valid, error-valued
    formulas.insert("B5".to_string(), "=SUM(45,5)".to_string()); // valid, numeric
    formulas.insert("B6".to_string(), "=NOPE((".to_string()); // engine parse failure
    formulas.insert("B7".to_string(), "=Inputs!B2*2".to_string()); // cross-sheet
    let sheets = vec![
        SpreadsheetModelSheetInput {
            name: "Model".to_string(),
            rows: vec![
                vec!["Metric".to_string(), "Value".to_string()],
                vec!["Revenue".to_string(), "120".to_string()],
                vec!["Divisor".to_string(), "0".to_string()],
                vec!["Ratio".to_string(), "#DIV/0!".to_string()],
                vec!["Sum".to_string(), "50".to_string()],
                vec!["Broken".to_string(), "#ERROR!".to_string()],
                vec!["Cross".to_string(), "10".to_string()],
            ],
            formulas,
            number_formats: BTreeMap::new(),
            start_row: Some(1),
            start_column: Some(1),
        },
        SpreadsheetModelSheetInput {
            name: "Inputs".to_string(),
            rows: vec![
                vec!["Input".to_string(), "Amount".to_string()],
                vec!["Base".to_string(), "5".to_string()],
            ],
            formulas: BTreeMap::new(),
            number_formats: BTreeMap::new(),
            start_row: Some(1),
            start_column: Some(1),
        },
    ];
    let created = create_model(
        &dir.path().join("duckdb"),
        SpreadsheetModelCreateInput {
            project_id: None,
            session_id: None,
            title: "errors_and_fills".to_string(),
            source_path: None,
            format: "xlsx".to_string(),
            sheets,
            sources: Vec::new(),
            imported_metadata: BTreeMap::new(),
        },
    )
    .expect("materialize spreadsheet model");

    let export_path = dir.path().join("errors_and_fills_export.xlsx");
    let (_, message) = export_artifact_mode_to_path(
        &export_path,
        ArtifactModeExportRequest {
            kind: "spreadsheet".to_string(),
            title: "errors_and_fills".to_string(),
            format: "xlsx".to_string(),
            export_id: None,
            model_id: Some(created.model_id.clone()),
            snapshot_id: None,
            source_path: None,
            sheet_name: None,
            body_text: None,
            columns: Vec::new(),
            rows: Vec::new(),
            confirm_rebuild: false,
            save_in_place: false,
        },
    )
    .expect("export spreadsheet model to xlsx");
    assert!(
        message.contains("Rebuilt workbook"),
        "a model without a source package must use the rebuilt writer: {message}"
    );

    assert_xlsx_parts_well_formed(&export_path);

    let sheet_xml = zip_entry_text(&export_path, "xl/worksheets/sheet1.xml");
    // Valid error-valued formula: exported with its cached error, never a
    // bogus number, and with no style (`s=`) attribute — i.e. no fill.
    assert!(
        sheet_xml.contains(r#"<c r="B4" t="e"><f>B2/B3</f><v>#DIV/0!</v></c>"#),
        "error formula must export unstyled with a typed cached error: {sheet_xml}"
    );
    assert!(
        sheet_xml.contains(r#"<c r="B5"><f>SUM(45,5)</f><v>50</v></c>"#),
        "numeric formula must export unstyled with its cached value: {sheet_xml}"
    );
    assert!(
        sheet_xml.contains("<f>Inputs!B2*2</f>"),
        "cross-sheet formula must survive: {sheet_xml}"
    );
    // Engine parse failures (#ERROR!) must never reach an <f> element —
    // Excel cannot parse them either and repairs the cell down to 0.
    assert!(
        !sheet_xml.contains("NOPE"),
        "unparsable formula text leaked into the worksheet inline: {sheet_xml}"
    );
    assert!(
        sheet_xml.contains(r#"<c r="B6" t="s">"#),
        "unparsable formula must fall back to a shared string cell: {sheet_xml}"
    );

    // No provenance/change fill leaves the app: the light-blue formula fill
    // must be gone from the styles part entirely.
    let styles_xml = zip_entry_text(&export_path, "xl/styles.xml");
    assert!(
        !styles_xml.contains("EAF4FF"),
        "exported styles still carry the in-app formula fill: {styles_xml}"
    );

    // Re-import: parseable formulas intact; the unparsable one degrades to
    // its literal text (visible, but no longer corrupts the workbook).
    let reimported = parse_spreadsheet_workbook_model(&export_path.to_string_lossy())
        .expect("re-import exported workbook");
    let model_sheet = &reimported.sheets[0];
    assert_eq!(model_sheet.formulas.get("B4"), Some(&"=B2/B3".to_string()));
    assert_eq!(
        model_sheet.formulas.get("B5"),
        Some(&"=SUM(45,5)".to_string())
    );
    assert_eq!(
        model_sheet.formulas.get("B7"),
        Some(&"=Inputs!B2*2".to_string())
    );
    assert_eq!(model_sheet.formulas.get("B6"), None);
    assert_eq!(cell_at(model_sheet, 5, 1), "=NOPE((");
}

// ── Charts (Track E) ───────────────────────────────────────────

use glasswork_lib::spreadsheet::ops::{
    SpreadsheetChartKind, SpreadsheetChartSeries, SpreadsheetChartSpec,
    SpreadsheetChartWaterfallRole,
};

fn chart_series(values: &str) -> SpreadsheetChartSeries {
    SpreadsheetChartSeries {
        name: None,
        values: values.to_string(),
        secondary_axis: false,
        line_on_combo: false,
        color: None,
        point_colors: None,
        data_labels: None,
        waterfall_role: None,
    }
}

fn chart_spec(
    kind: SpreadsheetChartKind,
    categories: &str,
    series: Vec<SpreadsheetChartSeries>,
) -> SpreadsheetChartSpec {
    SpreadsheetChartSpec {
        kind,
        placement: None,
        sparkline: None,
        title: Some("Golden chart".to_string()),
        categories: Some(categories.to_string()),
        series,
        x_axis: None,
        y_axis: None,
        y2_axis: None,
        legend: None,
        style: None,
    }
}

fn add_chart_op(
    sheet: &str,
    anchor: &str,
    spec: SpreadsheetChartSpec,
) -> SpreadsheetModelOperation {
    SpreadsheetModelOperation::AddChart {
        sheet_name: sheet.to_string(),
        anchor_cell: anchor.to_string(),
        width: None,
        height: None,
        spec,
        chart_id: None,
    }
}

/// (a) Surgery export of an imported package with a column chart AND a
/// live waterfall (helper formulas + chart in ONE batch): the chart and
/// drawing parts wire in, every part stays well-formed, and untouched
/// original parts stay byte-identical.
#[test]
fn zip_surgery_injects_charts_and_keeps_untouched_parts_byte_identical() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = write_multi_sheet_fixture(dir.path());
    let (_, model_id) = import_model(&fixture, dir.path(), "charts_surgery");

    // Column chart over the Inputs values.
    apply_ops(
        &model_id,
        vec![add_chart_op(
            "Inputs",
            "E2",
            chart_spec(
                SpreadsheetChartKind::Column,
                "Inputs!$A$2:$A$3",
                vec![chart_series("Inputs!$B$2:$B$3")],
            ),
        )],
    );
    // Live waterfall: helper formulas and the chart land in ONE batch, so
    // the exported bridge recalculates with the model.
    apply_ops(
        &model_id,
        vec![
            SpreadsheetModelOperation::SetCells {
                sheet_name: "Summary".to_string(),
                cells: [
                    ("B9", Some("Start"), None),
                    ("C9", Some("Change"), None),
                    ("D9", Some("End"), None),
                    ("B10", None, Some("=0")),
                    ("C10", None, Some("=B11")),
                    ("D10", None, Some("=0")),
                    ("B11", None, Some("=B1")),
                    ("C11", None, Some("=B2-B1")),
                    ("D11", None, Some("=B2")),
                ]
                .into_iter()
                .map(|(cell_ref, value, formula)| SpreadsheetCellEdit {
                    cached_value_type: None,
                    cell_ref: cell_ref.to_string(),
                    value: value.map(|text: &str| json!(text)),
                    formula: formula.map(str::to_string),
                    number_format: None,
                })
                .collect(),
            },
            add_chart_op(
                "Summary",
                "F2",
                chart_spec(
                    SpreadsheetChartKind::Waterfall,
                    "Summary!$B$9:$D$9",
                    vec![
                        SpreadsheetChartSeries {
                            name: Some("Base".to_string()),
                            waterfall_role: Some(SpreadsheetChartWaterfallRole::Base),
                            ..chart_series("Summary!$B$10:$D$10")
                        },
                        SpreadsheetChartSeries {
                            name: Some("Change".to_string()),
                            waterfall_role: Some(SpreadsheetChartWaterfallRole::Delta),
                            ..chart_series("Summary!$B$11:$D$11")
                        },
                    ],
                ),
            ),
        ],
    );

    let export_path = dir.path().join("charts_surgery_export.xlsx");
    let (_, message) = export_model(&model_id, &export_path);
    assert!(
        message.contains("Lossless in-place export"),
        "chart injection must stay on the surgery path: {message}"
    );

    // Chart and drawing parts wired in (one drawing per chart-bearing
    // sheet), waterfall grouping intact.
    let chart1 = zip_entry_text(&export_path, "xl/charts/chart1.xml");
    assert!(chart1.contains("Inputs!$B$2:$B$3"), "column chart values");
    let chart2 = zip_entry_text(&export_path, "xl/charts/chart2.xml");
    assert!(
        chart2.contains("<c:grouping val=\"stacked\"/>") && chart2.contains("<a:noFill/>"),
        "waterfall exports as stacked columns with an invisible base: {chart2}"
    );
    for part in [
        "xl/drawings/drawing1.xml",
        "xl/drawings/_rels/drawing1.xml.rels",
        "xl/drawings/drawing2.xml",
        "xl/drawings/_rels/drawing2.xml.rels",
    ] {
        zip_entry_bytes(&export_path, part);
    }
    let content_types = zip_entry_text(&export_path, "[Content_Types].xml");
    assert!(
        content_types.contains("/xl/charts/chart1.xml")
            && content_types.contains("/xl/charts/chart2.xml")
            && content_types.contains("/xl/drawings/drawing1.xml"),
        "content types gained the chart and drawing overrides: {content_types}"
    );
    let sheet1 = zip_entry_text(&export_path, "xl/worksheets/sheet1.xml");
    assert!(
        sheet1.contains("<drawing r:id="),
        "worksheet references its drawing: {sheet1}"
    );

    // Untouched original parts survive byte-for-byte.
    for untouched in [
        "xl/theme/theme1.xml",
        "docProps/core.xml",
        "docProps/app.xml",
    ] {
        assert_eq!(
            zip_entry_bytes(&fixture, untouched),
            zip_entry_bytes(&export_path, untouched),
            "{untouched} must be byte-identical"
        );
    }

    match openpyxl_keep_vba_check(&export_path) {
        Some(Ok(())) => {}
        Some(Err(stderr)) => panic!("openpyxl failed to load the chart export: {stderr}"),
        None => eprintln!("openpyxl unavailable; skipping load check"),
    }
}

/// (b) The rebuilt path (no retained package) exports charts too, and says
/// so in its message.
#[test]
fn rebuilt_export_includes_charts() {
    ensure_db_initialized();
    let dir = tempfile::tempdir().unwrap();
    let created = create_model(
        &dir.path().join("duckdb"),
        SpreadsheetModelCreateInput {
            project_id: None,
            session_id: None,
            title: "Rebuilt charts".to_string(),
            source_path: None, // no package: export must rebuild
            format: "xlsx".to_string(),
            sheets: vec![SpreadsheetModelSheetInput {
                name: "Data".to_string(),
                rows: vec![
                    vec!["Q1".to_string(), "10".to_string()],
                    vec!["Q2".to_string(), "20".to_string()],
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
    apply_ops(
        &created.model_id,
        vec![add_chart_op(
            "Data",
            "D2",
            chart_spec(
                SpreadsheetChartKind::Column,
                "Data!$A$1:$A$2",
                vec![chart_series("Data!$B$1:$B$2")],
            ),
        )],
    );

    let export_path = dir.path().join("rebuilt_charts_export.xlsx");
    let (_, message) = export_model(&created.model_id, &export_path);
    assert!(
        message.contains("Rebuilt workbook"),
        "no package means the rebuilt path: {message}"
    );
    assert!(
        message.contains("charts"),
        "rebuilt message must claim chart export: {message}"
    );
    let chart1 = zip_entry_text(&export_path, "xl/charts/chart1.xml");
    assert!(chart1.contains("Data!$B$1:$B$2"), "chart values wired");
}

/// A package that binds the relationships prefix per element (openpyxl's
/// habit) gains a sheet and two charts, one on an imported sheet and one on
/// the added sheet. Every inserted `<sheet>` and `<drawing>` must bind `r`
/// itself: the live 2026-10-05 exports left it unbound and openpyxl,
/// xmllint and LibreOffice rejected the file while the app said "Exported".
#[test]
fn zip_surgery_added_sheet_and_chart_survive_element_local_relationship_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = write_element_local_relationship_prefix_fixture(dir.path());
    let (_, model_id) = import_model(&fixture, dir.path(), "element_local_prefix");

    apply_ops(
        &model_id,
        vec![
            SpreadsheetModelOperation::AddSheet {
                name: "Summary 2".to_string(),
                index: None,
            },
            SpreadsheetModelOperation::SetCells {
                sheet_name: "Summary 2".to_string(),
                cells: [
                    ("A1", "Program"),
                    ("A2", "Open play"),
                    ("B1", "Revenue"),
                    ("B2", "1260"),
                ]
                .into_iter()
                .map(|(cell_ref, text)| SpreadsheetCellEdit {
                    cached_value_type: None,
                    cell_ref: cell_ref.to_string(),
                    value: Some(match text.parse::<f64>() {
                        Ok(number) => json!(number),
                        Err(_) => json!(text),
                    }),
                    formula: None,
                    number_format: None,
                })
                .collect(),
            },
            add_chart_op(
                "Inputs",
                "E2",
                chart_spec(
                    SpreadsheetChartKind::Column,
                    "Inputs!$A$2:$A$3",
                    vec![chart_series("Inputs!$B$2:$B$3")],
                ),
            ),
            add_chart_op(
                "Summary 2",
                "D2",
                chart_spec(
                    SpreadsheetChartKind::Bar,
                    "'Summary 2'!$A$2:$A$2",
                    vec![chart_series("'Summary 2'!$B$2:$B$2")],
                ),
            ),
        ],
    );

    // `export_model` runs the namespace-aware well-formedness check over
    // every part; with either local declaration missing it panics here.
    let export_path = dir.path().join("element_local_prefix_export.xlsx");
    let (reimported, message) = export_model(&model_id, &export_path);
    assert!(
        message.contains("Lossless in-place export"),
        "the added sheet and charts must stay on the surgery path: {message}"
    );
    let workbook = zip_entry_text(&export_path, "xl/workbook.xml");
    assert!(
        !workbook.contains("<workbook xmlns:r")
            && !workbook.contains(
                r#"relationships" xmlns="http://schemas.openxmlformats.org/spreadsheetml"#
            ),
        "the fixture's root must still leave r unbound, or this golden proves nothing: {workbook}"
    );
    assert!(
        workbook.contains(r#"<sheet name="Summary 2" sheetId="3" r:id="rId"#)
            && workbook.matches("xmlns:r=").count() == 3,
        "the inserted <sheet> binds r like its siblings: {workbook}"
    );
    let sheet1 = zip_entry_text(&export_path, "xl/worksheets/sheet1.xml");
    assert!(
        sheet1.contains(r#"<drawing r:id="rId1" xmlns:r="#),
        "the inserted <drawing> binds r on an imported sheet whose root does not: {sheet1}"
    );
    let sheet3 = zip_entry_text(&export_path, "xl/worksheets/sheet3.xml");
    assert!(
        sheet3.contains("<drawing r:id="),
        "the added sheet carries its chart: {sheet3}"
    );
    let names: Vec<&str> = reimported
        .sheets
        .iter()
        .map(|sheet| sheet.name.as_str())
        .collect();
    assert_eq!(names, ["Inputs", "Summary", "Summary 2"]);

    match openpyxl_keep_vba_check(&export_path) {
        Some(Ok(())) => {}
        Some(Err(stderr)) => panic!("openpyxl rejected the element-local prefix export: {stderr}"),
        None => eprintln!("openpyxl unavailable; skipping load check"),
    }
}

/// Copy a package, passing each XML part through `edit`.
fn copy_package_editing(source: &Path, target: &Path, edit: impl Fn(&str, String) -> String) {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(source).unwrap()).unwrap();
    let mut writer = zip::ZipWriter::new(std::fs::File::create(target).unwrap());
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).unwrap();
        let name = entry.name().unwrap().to_string();
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        if name.ends_with(".xml") {
            bytes = edit(&name, String::from_utf8(bytes).unwrap()).into_bytes();
        }
        writer
            .start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(&bytes).unwrap();
    }
    writer.finish().unwrap();
}

/// Exports from builds before 2026-10-05 left `r` unbound on the `<sheet>`
/// and `<drawing>` they inserted into an openpyxl-style package (the live
/// `_v02`/`_v03` files). Re-opening such a file and editing a cell must
/// export a package every reader opens, still in place: the workbook part
/// used to be copied as is because no sheet's wiring changed, and the
/// worksheet's unbound `<drawing>` sent the export to the rebuild.
#[test]
fn zip_surgery_reexport_heals_an_earlier_unbound_relationship_prefix() {
    const DECLARATION: &str =
        r#" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;
    let dir = tempfile::tempdir().unwrap();
    let fixture = write_element_local_relationship_prefix_fixture(dir.path());
    let (_, model_id) = import_model(&fixture, dir.path(), "earlier_export_source");
    apply_ops(
        &model_id,
        vec![
            SpreadsheetModelOperation::AddSheet {
                name: "Summary 2".to_string(),
                index: None,
            },
            add_chart_op(
                "Inputs",
                "E2",
                chart_spec(
                    SpreadsheetChartKind::Column,
                    "Inputs!$A$2:$A$3",
                    vec![chart_series("Inputs!$B$2:$B$3")],
                ),
            ),
        ],
    );
    let good_export = dir.path().join("earlier_export_good.xlsx");
    export_model(&model_id, &good_export);

    // `_v02` left only the added <sheet> unbound; `_v03` also its <drawing>.
    for (label, unbind_drawing) in [("v02", false), ("v03", true)] {
        let corrupt = dir.path().join(format!("earlier_export_{label}.xlsx"));
        // Drop the local declaration from the element that starts with `open`.
        let unbind = |xml: String, open: &str| {
            let start = xml.find(open).expect("element present");
            let end = start + xml[start..].find("/>").expect("empty element");
            let element = xml[start..end].replace(DECLARATION, "");
            assert!(element.contains("r:id="), "{element}");
            format!("{}{element}{}", &xml[..start], &xml[end..])
        };
        copy_package_editing(&good_export, &corrupt, |name, xml| match name {
            "xl/workbook.xml" => unbind(xml, r#"<sheet name="Summary 2""#),
            "xl/worksheets/sheet1.xml" if unbind_drawing => unbind(xml, "<drawing "),
            _ => xml,
        });
        let workbook = zip_entry_text(&corrupt, "xl/workbook.xml");
        assert!(
            workbook.matches("xmlns:r=").count() == 2 && workbook.contains(r#"fullCalcOnLoad="1""#),
            "{label}: the copy must hold the unbound <sheet> and need no calcPr patch: {workbook}"
        );
        assert_eq!(
            !zip_entry_text(&corrupt, "xl/worksheets/sheet1.xml").contains("xmlns:r="),
            unbind_drawing,
            "{label}: the copy's <drawing> binding"
        );

        // Normal import stays strict. Explicit recovery preserves the source
        // and validates the repaired copy through the real host planner.
        let original_bytes = std::fs::read(&corrupt).unwrap();
        assert!(parse_spreadsheet_workbook_model(&corrupt.to_string_lossy()).is_err());
        let recovered = dir
            .path()
            .join(format!("earlier_export_{label}_recovered.xlsx"));
        let recovery =
            glasswork_lib::spreadsheet::recover_workbook_copy_to_new_path(&corrupt, &recovered)
                .expect("explicit historical recovery copy");
        assert_eq!(
            std::fs::read(&corrupt).unwrap(),
            original_bytes,
            "{label}: original unchanged"
        );
        assert_eq!(
            recovery.changed_parts.len(),
            if unbind_drawing { 2 } else { 1 }
        );
        assert!(recovery
            .changed_parts
            .contains(&"xl/workbook.xml".to_string()));
        if unbind_drawing {
            assert!(recovery
                .changed_parts
                .contains(&"xl/worksheets/sheet1.xml".to_string()));
        }
        // Preserve every retained member, allowing only the named namespace insertions.
        let mut before_zip = zip::ZipArchive::new(std::fs::File::open(&corrupt).unwrap()).unwrap();
        let mut after_zip = zip::ZipArchive::new(std::fs::File::open(&recovered).unwrap()).unwrap();
        assert_eq!(before_zip.len(), after_zip.len(), "{label}: no member loss");
        for index in 0..before_zip.len() {
            let mut entry = before_zip.by_index(index).unwrap();
            let name = entry.name().unwrap().into_owned();
            let mut before = Vec::new();
            entry.read_to_end(&mut before).unwrap();
            let mut after = Vec::new();
            after_zip
                .by_name(&name)
                .unwrap()
                .read_to_end(&mut after)
                .unwrap();
            if recovery.changed_parts.contains(&name) {
                let xml = String::from_utf8(before).unwrap();
                let root = if name == "xl/workbook.xml" {
                    "<workbook"
                } else {
                    "<worksheet"
                };
                assert_eq!(
                    after,
                    xml.replacen(root, &format!("{root}{DECLARATION}"), 1)
                        .into_bytes(),
                    "{label}: narrow repair {name}"
                );
            } else {
                assert_eq!(after, before, "{label}: preserve {name}");
            }
        }
        assert!(
            glasswork_lib::spreadsheet::recover_workbook_copy_to_new_path(&corrupt, &corrupt)
                .is_err()
        );
        assert_eq!(
            std::fs::read(&corrupt).unwrap(),
            original_bytes,
            "{label}: no overwrite"
        );
        let (_, model_id) =
            import_model(&recovered, dir.path(), &format!("earlier_export_{label}"));
        edit_cell(&model_id, "Summary", "A1", json!("Checked"));
        let export_path = dir
            .path()
            .join(format!("earlier_export_{label}_export.xlsx"));
        // `export_model` runs the namespace-aware check over every part.
        let (reimported, message) = export_model(&model_id, &export_path);
        assert!(
            message.starts_with("Lossless in-place export: patched the original workbook package"),
            "{label}: explicit recovery keeps the later export in place: {message}"
        );
        // Repair was named by the explicit recovery receipt, never silently
        // performed by ordinary import. The already-repaired export needs no
        // second namespace repair.
        assert!(!message.contains("Repaired 1 part"), "{label}: {message}");
        assert!(!message.contains("Repaired 2 parts"), "{label}: {message}");
        assert_eq!(cell_at(&reimported.sheets[1], 0, 0), "Checked", "{label}");
        let names: Vec<&str> = reimported
            .sheets
            .iter()
            .map(|sheet| sheet.name.as_str())
            .collect();
        assert_eq!(names, ["Inputs", "Summary", "Summary 2"], "{label}");
        match openpyxl_keep_vba_check(&export_path) {
            Some(Ok(())) => {}
            Some(Err(stderr)) => panic!("{label}: openpyxl rejected the re-export: {stderr}"),
            None => eprintln!("openpyxl unavailable; skipping load check"),
        }
    }
}

/// (c) A chart added to a sheet that ALREADY has a drawing (an embedded
/// image): the donor anchors merge into the existing drawing part — both
/// the picture and the chart coexist, and the media survives byte-for-byte.
#[test]
fn zip_surgery_chart_coexists_with_an_existing_drawing() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = write_image_fixture(dir.path());
    let (_, model_id) = import_model(&fixture, dir.path(), "charts_with_image");

    apply_ops(
        &model_id,
        vec![add_chart_op(
            "Pics",
            "E2",
            chart_spec(
                SpreadsheetChartKind::Column,
                "Pics!$A$2:$A$2",
                vec![chart_series("Pics!$B$2:$B$2")],
            ),
        )],
    );

    let export_path = dir.path().join("charts_with_image_export.xlsx");
    let (_, message) = export_model(&model_id, &export_path);
    assert!(
        message.contains("Lossless in-place export"),
        "expected the surgery path: {message}"
    );

    // ONE drawing part holds both anchors: the original picture and the
    // injected chart frame.
    let drawing = zip_entry_text(&export_path, "xl/drawings/drawing1.xml");
    assert!(
        drawing.contains("<xdr:pic>"),
        "image anchor kept: {drawing}"
    );
    assert!(
        drawing.contains("graphicFrame"),
        "chart anchor merged in: {drawing}"
    );
    let drawing_rels = zip_entry_text(&export_path, "xl/drawings/_rels/drawing1.xml.rels");
    assert!(
        drawing_rels.contains("image1.png") && drawing_rels.contains("charts/chart1.xml"),
        "drawing rels wire both the image and the chart: {drawing_rels}"
    );
    assert_eq!(
        zip_entry_bytes(&export_path, "xl/media/image1.png"),
        tiny_png(),
        "embedded media survives byte-for-byte"
    );
    // No second drawing part was added for the sheet.
    let file = std::fs::File::open(&export_path).unwrap();
    let archive = zip::ZipArchive::new(file).unwrap();
    let drawing_parts = archive
        .file_names()
        .map(|name| name.unwrap())
        .filter(|name| name.starts_with("xl/drawings/drawing") && name.ends_with(".xml"))
        .count();
    assert_eq!(drawing_parts, 1, "chart merged into the existing drawing");

    match openpyxl_keep_vba_check(&export_path) {
        Some(Ok(())) => {}
        Some(Err(stderr)) => panic!("openpyxl failed to load the merged-drawing export: {stderr}"),
        None => eprintln!("openpyxl unavailable; skipping load check"),
    }
}

/// SH-19: the donor chart anchor uses `a:`, bound only on the donor drawing's
/// root. Merged into a drawing whose root binds only `xdr`, it must declare
/// `a` itself, or the export leaves the lossless path.
#[test]
fn zip_surgery_chart_merges_into_a_drawing_whose_root_binds_only_xdr() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = write_drawing_root_binds_only_xdr_fixture(dir.path());
    let (_, model_id) = import_model(&fixture, dir.path(), "drawing_root_binds_only_xdr");

    apply_ops(
        &model_id,
        vec![add_chart_op(
            "Pics",
            "E2",
            chart_spec(
                SpreadsheetChartKind::Column,
                "Pics!$A$2:$A$2",
                vec![chart_series("Pics!$B$2:$B$2")],
            ),
        )],
    );

    // `export_model` runs the namespace-aware well-formedness check over
    // every part, so an unbound prefix in the merged drawing panics there.
    let export_path = dir.path().join("drawing_root_binds_only_xdr_export.xlsx");
    let (_, message) = export_model(&model_id, &export_path);
    assert!(
        message.contains("Lossless in-place export"),
        "the merged chart must stay on the surgery path: {message}"
    );
    let drawing = zip_entry_text(&export_path, "xl/drawings/drawing1.xml");
    let root = &drawing[drawing.find("<xdr:wsDr").unwrap()..];
    let root = &root[..root.find('>').unwrap()];
    assert!(
        !root.contains("xmlns:a="),
        "the drawing root must still leave a unbound, or this golden proves nothing: {root}"
    );
    assert!(
        drawing.contains("<xdr:pic>") && drawing.contains("graphicFrame"),
        "picture and chart anchors share the drawing: {drawing}"
    );
}

/// Depth of the `<drawing>` element inside a worksheet part: 1 means a
/// direct child of `<worksheet>`, the only schema-valid position.
fn worksheet_drawing_depth(sheet_xml: &str) -> Option<usize> {
    let mut reader = quick_xml::Reader::from_str(sheet_xml);
    let mut depth = 0usize;
    loop {
        match reader.read_event().expect("well-formed sheet xml") {
            quick_xml::events::Event::Start(element) => {
                depth += 1;
                if element.local_name().as_ref() == b"drawing" {
                    return Some(depth - 1);
                }
            }
            quick_xml::events::Event::Empty(element) => {
                if element.local_name().as_ref() == b"drawing" {
                    return Some(depth);
                }
            }
            quick_xml::events::Event::End(_) => depth -= 1,
            quick_xml::events::Event::Eof => return None,
            _ => {}
        }
    }
}

/// (d) FINDING regression: a data-bar conditional format nests an
/// `<extLst>` inside its `<cfRule>`; the drawing insertion used to pick
/// that nested marker and ship `<drawing>` INSIDE the rule — a
/// schema-invalid worksheet sold as "Lossless in-place export" (Excel's
/// repair dialog). The drawing must land as a direct child of
/// `<worksheet>`, after the conditional formatting.
#[test]
fn zip_surgery_chart_lands_at_top_level_beside_data_bar_conditional_format() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("data_bar.xlsx");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet();
    sheet.set_name("Cond").unwrap();
    sheet.write_string(0, 0, "x").unwrap();
    sheet.write_number(0, 1, 1.0).unwrap();
    sheet.write_string(1, 0, "y").unwrap();
    sheet.write_number(1, 1, 2.0).unwrap();
    sheet.write_string(2, 0, "z").unwrap();
    sheet.write_number(2, 1, 3.0).unwrap();
    sheet
        .add_conditional_format(
            0,
            1,
            2,
            1,
            &rust_xlsxwriter::ConditionalFormatDataBar::new(),
        )
        .unwrap();
    workbook.save(&path).unwrap();
    assert!(
        zip_entry_text(&path, "xl/worksheets/sheet1.xml").contains("<extLst>"),
        "fixture must carry the nested extLst that triggered the defect"
    );

    let (_, model_id) = import_model(&path, dir.path(), "data_bar_chart");
    apply_ops(
        &model_id,
        vec![add_chart_op(
            "Cond",
            "E2",
            chart_spec(
                SpreadsheetChartKind::Column,
                "Cond!$A$1:$A$3",
                vec![chart_series("Cond!$B$1:$B$3")],
            ),
        )],
    );

    let export_path = dir.path().join("data_bar_chart_export.xlsx");
    let (_, message) = export_model(&model_id, &export_path);
    assert!(
        message.contains("Lossless in-place export"),
        "expected the surgery path: {message}"
    );

    let sheet_xml = zip_entry_text(&export_path, "xl/worksheets/sheet1.xml");
    assert_eq!(
        worksheet_drawing_depth(&sheet_xml),
        Some(1),
        "<drawing> must be a direct child of <worksheet>: {sheet_xml}"
    );
    let drawing_at = sheet_xml.find("<drawing ").expect("drawing element");
    let rule_close = sheet_xml
        .find("</conditionalFormatting>")
        .expect("conditional formatting survives");
    assert!(
        drawing_at > rule_close,
        "drawing must follow the conditional formatting, not sit inside it: {sheet_xml}"
    );

    match openpyxl_keep_vba_check(&export_path) {
        Some(Ok(())) => {}
        Some(Err(stderr)) => panic!("openpyxl failed to load the data-bar export: {stderr}"),
        None => eprintln!("openpyxl unavailable; skipping load check"),
    }
}

/// FINDING regression: a ghost whose name collides with a model sheet only
/// beyond ASCII case ("RÉSUMÉ" vs "résumé") slipped past the ASCII-only
/// guard and wired duplicate <sheet> entries — Excel treats names as
/// case-insensitively unique in full Unicode, so it offered to repair.
#[test]
fn zip_surgery_drops_ghosts_colliding_beyond_ascii_case() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("unicode_ghost.xlsx");
    let mut workbook = Workbook::new();
    let data = workbook.add_worksheet();
    data.set_name("Data").unwrap();
    data.write_string(0, 0, "Metric").unwrap();
    data.write_number(0, 1, 7.0).unwrap();
    // Simulate an older import that omitted this empty sheet from the model.
    workbook.add_worksheet().set_name("RÉSUMÉ").unwrap();
    workbook.save(&path).unwrap();

    let (_, model_id) =
        import_model_with_legacy_ghosts(&path, dir.path(), "unicode_ghost", &["RÉSUMÉ"]);
    apply_ops(
        &model_id,
        vec![SpreadsheetModelOperation::AddSheet {
            name: "résumé".to_string(),
            index: None,
        }],
    );
    edit_cell(&model_id, "résumé", "A1", json!("cv"));

    let export_path = dir.path().join("unicode_ghost_export.xlsx");
    let (reimported, message) = export_model(&model_id, &export_path);
    assert!(
        message.contains("Lossless in-place export"),
        "expected the surgery path: {message}"
    );
    let workbook_xml = zip_entry_text(&export_path, "xl/workbook.xml");
    assert!(
        workbook_xml.contains(r#"name="résumé""#),
        "the model sheet is wired: {workbook_xml}"
    );
    assert!(
        !workbook_xml.contains(r#"name="RÉSUMÉ""#),
        "the colliding ghost must drop, not duplicate: {workbook_xml}"
    );
    let names: Vec<&str> = reimported
        .sheets
        .iter()
        .map(|sheet| sheet.name.as_str())
        .collect();
    assert_eq!(names, ["Data", "résumé"]);

    match openpyxl_keep_vba_check(&export_path) {
        Some(Ok(())) => {}
        Some(Err(stderr)) => panic!("openpyxl failed to load the unicode-ghost export: {stderr}"),
        None => eprintln!("openpyxl unavailable; skipping load check"),
    }
}

/// The `<sheets>...</sheets>` block of a workbook part, for byte-identity
/// assertions that tolerate the calcPr patch elsewhere in the part.
fn sheets_block(workbook_xml: &str) -> &str {
    let start = workbook_xml.find("<sheets").expect("sheets element");
    let end = workbook_xml.find("</sheets>").expect("sheets close") + "</sheets>".len();
    &workbook_xml[start..end]
}

/// [Data, EmptyGhost, More] with "More" active (activeTab="2").
fn write_empty_middle_active_fixture(dir: &Path) -> PathBuf {
    let path = dir.join("empty_middle_active.xlsx");
    let mut workbook = Workbook::new();
    let data = workbook.add_worksheet();
    data.set_name("Data").unwrap();
    data.write_string(0, 0, "Metric").unwrap();
    data.write_number(0, 1, 7.0).unwrap();
    workbook.add_worksheet().set_name("Blank").unwrap();
    let more = workbook.add_worksheet();
    more.set_name("More").unwrap();
    more.write_string(0, 0, "Note").unwrap();
    more.set_active(true);
    workbook.save(&path).unwrap();
    path
}

/// FINDING regression, part 1: a ghost BETWEEN two modeled sheets used to
/// force the <sheets> rewrite on every export (silently moving the ghost
/// to the tab-order end). A pure cell edit must keep the whole wiring —
/// <sheets> block, rels, content types — byte-identical, apart from the
/// provenance manifest override every export adds to the content types.
#[test]
fn zip_surgery_keeps_mid_package_ghost_position_on_pure_cell_edits() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = write_empty_middle_active_fixture(dir.path());
    let (_, model_id) =
        import_model_with_legacy_ghosts(&fixture, dir.path(), "ghost_position", &["Blank"]);

    edit_cell(&model_id, "Data", "B1", json!("9"));

    let export_path = dir.path().join("ghost_position_export.xlsx");
    let (_, message) = export_model(&model_id, &export_path);
    assert!(
        message.contains("Lossless in-place export"),
        "expected the surgery path: {message}"
    );

    let fixture_workbook = zip_entry_text(&fixture, "xl/workbook.xml");
    let export_workbook = zip_entry_text(&export_path, "xl/workbook.xml");
    assert_eq!(
        sheets_block(&fixture_workbook),
        sheets_block(&export_workbook),
        "a pure cell edit must keep the <sheets> block byte-identical, ghost in place"
    );
    assert!(
        export_workbook.contains(r#"activeTab="2""#),
        "the saved active tab still points at More: {export_workbook}"
    );
    assert_eq!(
        zip_entry_bytes(&export_path, "xl/_rels/workbook.xml.rels"),
        zip_entry_bytes(&fixture, "xl/_rels/workbook.xml.rels"),
        "workbook rels untouched"
    );
    // Every export embeds the provenance manifest, so its content-type
    // override is the one permitted addition; stripping it must restore
    // the fixture bytes exactly.
    let manifest_override = r#"<Override PartName="/customXml/glassworkSpreadsheetManifest.xml" ContentType="application/xml"/>"#;
    let export_content_types = zip_entry_text(&export_path, "[Content_Types].xml");
    assert!(
        export_content_types.contains(manifest_override),
        "the export carries the provenance manifest override: {export_content_types}"
    );
    assert_eq!(
        export_content_types.replacen(manifest_override, "", 1),
        zip_entry_text(&fixture, "[Content_Types].xml"),
        "content types untouched apart from the provenance manifest override"
    );
}

/// FINDING regression, part 2: when a structural change DOES rewrite the
/// <sheets> block, `workbookView activeTab` must be remapped with it —
/// the saved active tab used to keep its old index and select the wrong
/// (possibly hidden) sheet.
#[test]
fn zip_surgery_remaps_active_tab_when_the_sheet_set_changes() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = write_empty_middle_active_fixture(dir.path());
    let (_, model_id) =
        import_model_with_legacy_ghosts(&fixture, dir.path(), "active_tab_remap", &["Blank"]);

    apply_ops(
        &model_id,
        vec![SpreadsheetModelOperation::DeleteSheet {
            name: "Data".to_string(),
        }],
    );

    let export_path = dir.path().join("active_tab_remap_export.xlsx");
    let (reimported, message) = export_model(&model_id, &export_path);
    assert!(
        message.contains("Lossless in-place export"),
        "expected the surgery path: {message}"
    );

    let workbook_xml = zip_entry_text(&export_path, "xl/workbook.xml");
    // New order: the ghost keeps its relative position -> [Blank, More].
    let blank = workbook_xml.find(r#"name="Blank""#).expect("ghost wired");
    let more = workbook_xml.find(r#"name="More""#).expect("More wired");
    assert!(blank < more, "ghost keeps its position: {workbook_xml}");
    // "More" was activeTab=2 in the fixture; it now sits at index 1.
    assert!(
        workbook_xml.contains(r#"activeTab="1""#),
        "activeTab must follow More to its new index: {workbook_xml}"
    );
    let names: Vec<&str> = reimported
        .sheets
        .iter()
        .map(|sheet| sheet.name.as_str())
        .collect();
    assert_eq!(names, ["Blank", "More"]);
    assert!(reimported.sheets[0].rows.is_empty());

    match openpyxl_keep_vba_check(&export_path) {
        Some(Ok(())) => {}
        Some(Err(stderr)) => panic!("openpyxl failed to load the active-tab export: {stderr}"),
        None => eprintln!("openpyxl unavailable; skipping load check"),
    }
}

/// SL2: xlsx files a directory contributes to the donated corpus.
fn donated_workbooks_in(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| {
            path.extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("xlsx"))
        })
        .collect()
}

/// SL2: entry names of an xlsx package, in archive order.
fn zip_entry_names(path: &Path) -> Vec<String> {
    let file = std::fs::File::open(path).expect("open xlsx package");
    let archive = zip::ZipArchive::new(file).expect("read xlsx zip");
    archive
        .file_names()
        .map(|name| name.unwrap().into_owned())
        .collect()
}

/// Every export embeds the provenance manifest; these additions (and the
/// matching `[Content_Types].xml` override) are the ONLY permitted package
/// deltas outside the entries an edit legitimately touches.
fn is_provenance_manifest_entry(name: &str) -> bool {
    name.starts_with("customXml/")
}

const MANIFEST_CONTENT_TYPE_OVERRIDE: &str = r#"<Override PartName="/customXml/glassworkSpreadsheetManifest.xml" ContentType="application/xml"/>"#;

/// Remove every single-tag XML element whose text contains `needle` — the
/// test-side mirror of surgery's `remove_element_containing`, used to
/// normalize away calcChain wiring before byte comparison.
fn strip_elements_containing(text: &str, needle: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(hit) = rest.find(needle) {
        let start = rest[..hit].rfind('<').unwrap_or(0);
        let end = rest[hit..]
            .find("/>")
            .map(|offset| hit + offset + 2)
            .unwrap_or(rest.len());
        out.push_str(&rest[..start]);
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// SL2 per-entry byte identity: every source entry outside `touched` must be
/// SHA-identical in the export. Documented, deliberate deltas — the only
/// ones tolerated: the provenance manifest is ADDED (with its
/// `[Content_Types].xml` override), and `xl/calcChain.xml` is REMOVED with
/// its wiring (surgery policy: a stale calc chain would mislead Excel, which
/// rebuilds it; see xlsx_surgery.rs `calc_chain_wiring_is_removed_surgically`).
fn assert_untouched_entries_byte_identical(
    source: &Path,
    export: &Path,
    touched: &dyn Fn(&str) -> bool,
    label: &str,
) {
    let source_names: std::collections::BTreeSet<String> =
        zip_entry_names(source).into_iter().collect();
    let export_names: std::collections::BTreeSet<String> =
        zip_entry_names(export).into_iter().collect();

    for removed in source_names.difference(&export_names) {
        assert_eq!(
            removed, "xl/calcChain.xml",
            "{label}: entry {removed} vanished from the export"
        );
    }
    for added in export_names.difference(&source_names) {
        assert!(
            is_provenance_manifest_entry(added) || added.ends_with("_rels/.rels"),
            "{label}: unexpected added entry {added}"
        );
    }
    for name in &source_names {
        if touched(name) || name == "xl/calcChain.xml" {
            continue;
        }
        if name == "[Content_Types].xml" {
            let export_text = zip_entry_text(export, name);
            let source_text = zip_entry_text(source, name);
            assert_eq!(
                strip_elements_containing(
                    &export_text.replacen(MANIFEST_CONTENT_TYPE_OVERRIDE, "", 1),
                    "calcChain"
                ),
                strip_elements_containing(&source_text, "calcChain"),
                "{label}: [Content_Types].xml must differ only by the manifest \
                 override and the removed calcChain override"
            );
            continue;
        }
        if name == "xl/workbook.xml" {
            // Surgery sets fullCalcOnLoad="1" in <calcPr> — the documented
            // companion to the calcChain removal. Nothing else may differ.
            let export_text = zip_entry_text(export, name);
            let source_text = zip_entry_text(source, name);
            assert_eq!(
                strip_elements_containing(&export_text, "calcPr"),
                strip_elements_containing(&source_text, "calcPr"),
                "{label}: workbook.xml must differ only by the calcPr \
                 fullCalcOnLoad companion of the calcChain removal"
            );
            continue;
        }
        if name == "xl/_rels/workbook.xml.rels" {
            let export_text = zip_entry_text(export, name);
            let source_text = zip_entry_text(source, name);
            assert_eq!(
                strip_elements_containing(&export_text, "calcChain"),
                strip_elements_containing(&source_text, "calcChain"),
                "{label}: workbook rels must differ only by the removed \
                 calcChain relationship"
            );
            continue;
        }
        if name == "_rels/.rels" {
            // The manifest part is wired through the package rels; the source
            // relationships must all survive verbatim.
            let export_text = zip_entry_text(export, name);
            let source_text = zip_entry_text(source, name);
            if export_text != source_text {
                for relationship in source_text
                    .split("<Relationship ")
                    .skip(1)
                    .filter_map(|chunk| chunk.split("/>").next())
                {
                    assert!(
                        export_text.contains(relationship),
                        "{label}: package rels lost a source relationship: {relationship}"
                    );
                }
            }
            continue;
        }
        assert_eq!(
            zip_entry_bytes(export, name),
            zip_entry_bytes(source, name),
            "{label}: untouched entry {name} must be byte-identical"
        );
    }
}

/// Round-trips every donated real-world workbook in fixtures/roundtrip/ and
/// the gitignored fixtures/roundtrip/private/ (confidential models that run
/// on the donor's machine without ever being committed — master plan SL2).
///
/// Two passes per workbook, both on the real app paths:
/// 1. Unedited: import → export. Every source entry must survive
///    byte-identically (modulo the provenance manifest).
/// 2. Edited: import → one ledger cell edit on the first sheet → export.
///    Only the edited sheet part (plus sharedStrings/calcChain, which a
///    string edit and recalc legitimately rewrite) may change.
///
/// A source-to-saved-file oracle independent of GlassSheet's importer and
/// integrity checker. A probe edit must preserve every untouched scalar type
/// and value, and every nonvolatile formula cache (including cached errors).
#[test]
fn compatibility_import_preserves_whitespace_and_numeric_text_after_edit() {
    use calamine::{Data, Reader};
    let dir = tempfile::tempdir().unwrap();
    let fixture = dir.path().join("typed-text.xlsx");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet().set_name("Data").unwrap();
    for (row, text) in [" ", "\t", "00123", "2023"].into_iter().enumerate() {
        sheet.write_string(row as u32, 0, text).unwrap();
    }
    workbook.save(&fixture).unwrap();
    let (original, model_id) = import_model(&fixture, dir.path(), "typed-text");
    assert_eq!(original.sheets[0].rows[0], vec![" "]);
    assert_eq!(original.sheets[0].rows[1], vec!["\t"]);
    edit_cell(&model_id, "Data", "ZZ999", json!(0.0));
    let output = dir.path().join("edited.xlsx");
    let (_, message) = export_model(&model_id, &output);
    assert!(message.contains("Lossless in-place export"), "{message}");
    let mut reopened = calamine::open_workbook_auto(&output).unwrap();
    let values = reopened.worksheet_range("Data").unwrap();
    for (row, text) in [" ", "\t", "00123", "2023"].into_iter().enumerate() {
        assert_eq!(
            values.get_value((row as u32, 0)),
            Some(&Data::String(text.into()))
        );
    }
}

fn assert_donated_cell_values_preserved(
    source: &Path,
    saved: &Path,
    source_model: &ImportedSpreadsheetModel,
    edited_sheet: &str,
) {
    use calamine::{Data, Reader};
    let mut before = calamine::open_workbook_auto(source).unwrap();
    let mut after = calamine::open_workbook_auto(saved).unwrap();
    for sheet in before.sheet_names().to_vec() {
        let values = before.worksheet_range(&sheet).unwrap();
        let formulas = before.worksheet_formula(&sheet).unwrap();
        let expanded_formulas = &source_model
            .sheets
            .iter()
            .find(|source_sheet| source_sheet.name == sheet)
            .unwrap()
            .formulas;
        let saved_values = after.worksheet_range(&sheet).unwrap();
        let (start_row, start_col) = values.start().unwrap_or((0, 0));
        for (row, col, value) in values.used_cells() {
            let coordinate = (row as u32 + start_row, col as u32 + start_col);
            // The only intentional scalar edit in the donated-file probe.
            if sheet == edited_sheet && coordinate == (998, 701) {
                continue;
            }
            // Calamine omits text for shared-formula followers. The source
            // import expands those references; they are still formula caches,
            // not scalar inputs subject to exact numeric equality.
            let reference =
                rust_xlsxwriter::utility::row_col_to_cell(coordinate.0, coordinate.1 as u16);
            let formula = expanded_formulas
                .get(&reference)
                .or_else(|| formulas.get_value(coordinate))
                .map(String::as_str)
                .unwrap_or_default()
                .to_ascii_uppercase();
            if ["TODAY(", "NOW(", "RAND(", "RANDBETWEEN("]
                .iter()
                .any(|token| formula.contains(token))
            {
                continue;
            }
            let saved_value = saved_values.get_value(coordinate).unwrap_or(&Data::Empty);
            let numeric = |data: &Data| match data {
                Data::Float(value) => Some(*value),
                Data::Int(value) => Some(*value as f64),
                _ => None,
            };
            let equal = match (numeric(value), numeric(saved_value)) {
                (Some(a), Some(b)) if formula.is_empty() => a == b,
                (Some(a), Some(b)) => (a - b).abs() <= 1e-12 * a.abs().max(b.abs()).max(1.0),
                _ => value == saved_value,
            };
            assert!(
                equal,
                "untouched scalar/type or formula-cache drift at sheet {sheet}, row {}, column {}",
                coordinate.0 + 1,
                coordinate.1 + 1
            );
        }
    }
}

#[test]
fn donated_fixture_workbooks_round_trip() {
    let fixtures_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/roundtrip");
    let mut donated = donated_workbooks_in(&fixtures_dir);
    donated.extend(donated_workbooks_in(&fixtures_dir.join("private")));
    donated.sort();

    if donated.is_empty() {
        eprintln!(
            "fixtures/roundtrip/ has no donated workbooks yet; skipping. \
             Generated fixtures cover the path meanwhile."
        );
        return;
    }

    for (index, fixture) in donated.iter().enumerate() {
        let label = fixture.display().to_string();
        let dir = tempfile::tempdir().unwrap();

        // Pass 1 — unedited round trip: semantic equality AND whole-FILE
        // byte identity. The unedited-save idempotence path exports the
        // retained source package verbatim, so this is the GenOffice bar
        // (`saved == bytes`) asserted at full strength.
        let title = format!("donated_{index}");
        let trip = round_trip(fixture, dir.path(), &title);
        assert!(
            trip.export_message.contains("Unedited export"),
            "{label}: an unedited donated workbook must export as the \
             byte-identical copy, got: {}",
            trip.export_message
        );
        assert_sheets_semantically_equal(&trip.original.sheets, &trip.reimported.sheets, &label);
        let unedited_export = dir.path().join(format!("{title}_export.xlsx"));
        assert_eq!(
            std::fs::read(fixture).unwrap(),
            std::fs::read(&unedited_export).unwrap(),
            "{label}: an unedited save must be byte-identical to the source"
        );
        // Surgery REBUILDS materialized worksheet parts and sharedStrings
        // (stable-append) on edited exports by design (xlsx_surgery.rs
        // module doc) — semantic fidelity for imported sheets, byte
        // fidelity for everything else. styles.xml is append-only: real
        // workbooks make the import materialize explicit number formats,
        // so an edited export appends entries.
        let rebuild_class = |name: &str| {
            name.starts_with("xl/worksheets/")
                || name == "xl/sharedStrings.xml"
                || name == "xl/styles.xml"
        };

        // Pass 2 — edit one cell through the op ledger, then export. The
        // edited sheet's part changes; sharedStrings (new string) and
        // calcChain (recalc) may change; everything else is untouched.
        let edited_title = format!("donated_{index}_edited");
        let (edited_import, edited_model_id) = import_model(fixture, dir.path(), &edited_title);
        let first_sheet = edited_import
            .sheets
            .first()
            .unwrap_or_else(|| panic!("{label}: workbook has no sheets"))
            .name
            .clone();
        // A membership-neutral probe: numeric (never enters the shared-
        // string table — ANY string add/remove shifts the first-use-ordered
        // indices and rewrites every sheet, the recorded churn finding),
        // zero-valued and far-cornered so live-model dependents are
        // vanishingly unlikely to recalc.
        edit_cell(&edited_model_id, &first_sheet, "ZZ999", json!(0.0));
        let edited_export = dir.path().join(format!("{edited_title}_export.xlsx"));
        let (_, edited_message) = export_model(&edited_model_id, &edited_export);
        assert!(
            edited_message.contains("Lossless in-place export"),
            "{label}: edited export must stay on zip surgery, got: {edited_message}"
        );
        assert_xlsx_parts_well_formed(&edited_export);
        if let Ok(debug_dir) = std::env::var("SL2_DEBUG_DIR") {
            let stem = Path::new(&debug_dir).join(format!("donated_{index}"));
            std::fs::create_dir_all(&stem).unwrap();
            std::fs::copy(&unedited_export, stem.join("unedited.xlsx")).unwrap();
            std::fs::copy(&edited_export, stem.join("edited.xlsx")).unwrap();
        }
        assert_donated_cell_values_preserved(fixture, &edited_export, &edited_import, &first_sheet);
        assert_untouched_entries_byte_identical(
            fixture,
            &edited_export,
            &rebuild_class,
            &format!("{label} (edited)"),
        );
        // Export determinism, export-vs-re-export of the SAME edited
        // model: every entry must be byte-identical between two surgery
        // exports of one model state (this is where nondeterminism would
        // surface). Provenance-manifest entries are the only exclusion.
        let re_export = dir.path().join(format!("{edited_title}_re_export.xlsx"));
        let (_, re_export_message) = export_model(&edited_model_id, &re_export);
        assert!(
            re_export_message.contains("Lossless in-place export"),
            "{label}: re-export must stay on zip surgery, got: {re_export_message}"
        );
        let mut changed_between_exports: Vec<String> = zip_entry_names(&edited_export)
            .into_iter()
            .filter(|name| {
                zip_entry_bytes(&edited_export, name) != zip_entry_bytes(&re_export, name)
            })
            .filter(|name| !is_provenance_manifest_entry(name))
            .collect();
        changed_between_exports.sort();
        assert!(
            changed_between_exports.is_empty(),
            "{label}: re-exporting the same model state changed entries: \
             {changed_between_exports:?}"
        );
        // Edit blast radius, source-vs-edited-export: worksheet deltas on
        // live models are dependency-shaped (hydration recalc rewrites
        // caches), so they are diagnosed, not failed; the one-sheet
        // blast-radius bar stays pinned by the controlled synthetic
        // goldens above (stable-append test).
        let changed_sheets = zip_entry_names(fixture)
            .into_iter()
            .filter(|name| name.starts_with("xl/worksheets/"))
            .filter(|name| zip_entry_bytes(fixture, name) != zip_entry_bytes(&edited_export, name))
            .count();
        eprintln!(
            "{label}: probe edit changed {changed_sheets} worksheet part(s) \
             vs the source"
        );
        assert!(
            changed_sheets >= 1,
            "{label}: the probe edit must change its own sheet part"
        );
        // Formulas must survive an edited export: re-import it and compare
        // per-sheet formula maps against the source import (the numeric
        // probe adds no formula). This is the assertion that catches the
        // formula-to-literal-text corruption class.
        let reimport_title = format!("{edited_title}_reimport");
        let (reimported_edited, _) = import_model(&edited_export, dir.path(), &reimport_title);
        for (original_sheet, reimported_sheet) in trip
            .original
            .sheets
            .iter()
            .zip(reimported_edited.sheets.iter())
        {
            assert_eq!(
                original_sheet.formulas, reimported_sheet.formulas,
                "{label}: formulas changed across the edited round trip on \
                 sheet {}",
                original_sheet.name
            );
        }
    }
}

// ── Surgery anchor fidelity ─────────────────────────────────────

/// One sheet ("Data") with every anchor kind surgery moves: a merge
/// (E2:F3), a reference-free conditional format (A2:A5), a whole-number
/// validation (B4), an external hyperlink (D6), and a note (B7). With
/// `kept`, it also carries what surgery must keep and name: a conditional
/// format whose formula references cells (C2:C5) and a defined name on the
/// sheet.
fn write_anchor_fixture(dir: &Path, kept: bool) -> PathBuf {
    let name = if kept { "kept.xlsx" } else { "anchors.xlsx" };
    let path = dir.join(name);
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet().set_name("Data").unwrap();
    for row in 0..10u32 {
        sheet.write_number(row, 0, f64::from(row)).unwrap();
        sheet.write_number(row, 2, f64::from(row * 2)).unwrap();
    }
    sheet
        .merge_range(1, 4, 2, 5, "Merged", &Format::new())
        .unwrap();
    let above_five = rust_xlsxwriter::ConditionalFormatCell::new()
        .set_rule(rust_xlsxwriter::ConditionalFormatCellRule::GreaterThan(5))
        .set_format(Format::new().set_bold());
    sheet
        .add_conditional_format(1, 0, 4, 0, &above_five)
        .unwrap();
    let validation = rust_xlsxwriter::DataValidation::new()
        .allow_whole_number(rust_xlsxwriter::DataValidationRule::Between(1, 10));
    sheet.add_data_validation(3, 1, 3, 1, &validation).unwrap();
    sheet.write_url(5, 3, "https://example.com/").unwrap();
    let note = rust_xlsxwriter::Note::new("Check this");
    sheet.insert_note(6, 1, &note).unwrap();
    if kept {
        let referencing = rust_xlsxwriter::ConditionalFormatFormula::new()
            .set_rule("=$A2>5")
            .set_format(Format::new().set_italic());
        sheet
            .add_conditional_format(1, 2, 4, 2, &referencing)
            .unwrap();
        workbook.define_name("Sales", "=Data!$C$2:$C$9").unwrap();
    }
    workbook.save(&path).unwrap();
    path
}

/// Read a sheet's anchors back through openpyxl as
/// `merged=…;cf=…;dv=…;links=…;notes=…` (each sorted and comma-joined).
/// Skips (returns None) when python3/openpyxl is unavailable.
fn openpyxl_anchors(path: &Path, sheet: &str) -> Option<Result<String, String>> {
    let script = r#"
import sys, openpyxl
ws = openpyxl.load_workbook(sys.argv[1])[sys.argv[2]]
def joined(items):
    return ','.join(sorted(items))
cells = [c for row in ws.iter_rows() for c in row]
print(';'.join([
    'merged=' + joined(str(r) for r in ws.merged_cells.ranges),
    'cf=' + joined(str(f.sqref) for f in ws.conditional_formatting),
    'dv=' + joined(str(v.sqref) for v in ws.data_validations.dataValidation),
    'links=' + joined(c.coordinate for c in cells if c.hyperlink),
    'notes=' + joined(c.coordinate for c in cells if c.comment),
]))
"#;
    for binary in ["python3", "python"] {
        let Ok(output) = std::process::Command::new(binary)
            .arg("-c")
            .arg(script)
            .arg(path)
            .arg(sheet)
            .output()
        else {
            continue;
        };
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        if output.status.success() {
            return Some(Ok(String::from_utf8_lossy(&output.stdout)
                .trim()
                .to_string()));
        }
        if stderr.contains("ModuleNotFoundError") {
            return openpyxl_unavailable();
        }
        return Some(Err(stderr));
    }
    openpyxl_unavailable()
}

/// Rows inserted above every anchor: the merge, conditional format,
/// validation, hyperlink, and note all move with their cells, and the
/// export still earns "Lossless".
#[test]
fn zip_surgery_insert_rows_moves_merges_formats_validations_links_and_notes() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = write_anchor_fixture(dir.path(), false);
    let (_, model_id) = import_model(&fixture, dir.path(), "anchors_insert");
    apply_ops(
        &model_id,
        vec![SpreadsheetModelOperation::InsertRows {
            sheet_name: "Data".to_string(),
            row: 1,
            count: 2,
        }],
    );
    let export_path = dir.path().join("anchors_insert_export.xlsx");
    let (_, message) = export_model(&model_id, &export_path);
    assert!(message.contains("Lossless in-place export"), "{message}");

    let sheet_xml = zip_entry_text(&export_path, "xl/worksheets/sheet1.xml");
    for moved in [
        r#"<mergeCell ref="E4:F5"/>"#,
        r#"<conditionalFormatting sqref="A4:A7">"#,
        r#"sqref="B6""#,
        r#"<hyperlink ref="D8""#,
    ] {
        assert!(sheet_xml.contains(moved), "{moved}: {sheet_xml}");
    }
    let comments = zip_entry_text(&export_path, "xl/comments1.xml");
    assert!(comments.contains(r#"<comment ref="B9""#), "{comments}");
    let vml = zip_entry_text(&export_path, "xl/drawings/vmlDrawing1.vml");
    assert!(vml.contains("<x:Row>8</x:Row>"), "{vml}");

    match openpyxl_anchors(&export_path, "Data") {
        Some(Ok(report)) => {
            assert_eq!(report, "merged=E4:F5;cf=A4:A7;dv=B6;links=D8;notes=B9");
        }
        Some(Err(stderr)) => panic!("openpyxl failed on the remapped export: {stderr}"),
        None => eprintln!("openpyxl unavailable; skipping the anchor read-back"),
    }
}

/// Deleting the rows under the hyperlink and the note drops both (the
/// comment and its VML shape together); deleting a row inside the merge,
/// format, and validation ranges shrinks or moves them.
#[test]
fn zip_surgery_delete_rows_drops_notes_and_links_and_shrinks_merges() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = write_anchor_fixture(dir.path(), false);
    let (_, model_id) = import_model(&fixture, dir.path(), "anchors_delete");
    apply_ops(
        &model_id,
        vec![
            SpreadsheetModelOperation::DeleteRows {
                sheet_name: "Data".to_string(),
                row: 6,
                count: 2,
            },
            SpreadsheetModelOperation::DeleteRows {
                sheet_name: "Data".to_string(),
                row: 3,
                count: 1,
            },
        ],
    );
    let export_path = dir.path().join("anchors_delete_export.xlsx");
    let (_, message) = export_model(&model_id, &export_path);
    assert!(message.contains("Lossless in-place export"), "{message}");

    let sheet_xml = zip_entry_text(&export_path, "xl/worksheets/sheet1.xml");
    for expected in [
        r#"<mergeCell ref="E2:F2"/>"#,
        r#"<conditionalFormatting sqref="A2:A4">"#,
        r#"sqref="B3""#,
    ] {
        assert!(sheet_xml.contains(expected), "{expected}: {sheet_xml}");
    }
    assert!(!sheet_xml.contains("<hyperlink"), "{sheet_xml}");
    let comments = zip_entry_text(&export_path, "xl/comments1.xml");
    assert!(!comments.contains("<comment "), "{comments}");
    let vml = zip_entry_text(&export_path, "xl/drawings/vmlDrawing1.vml");
    assert!(!vml.contains(r#"ObjectType="Note""#), "{vml}");

    match openpyxl_anchors(&export_path, "Data") {
        Some(Ok(report)) => assert_eq!(report, "merged=E2:F2;cf=A2:A4;dv=B3;links=;notes="),
        Some(Err(stderr)) => panic!("openpyxl failed on the remapped export: {stderr}"),
        None => eprintln!("openpyxl unavailable; skipping the anchor read-back"),
    }
}

/// openpyxl ignores VML, so the note box is asserted in the XML: an
/// inserted column moves the comment, its shape's column, and both anchor
/// columns by one.
#[test]
fn zip_surgery_insert_cols_moves_the_note_anchor() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = write_anchor_fixture(dir.path(), false);
    let (_, model_id) = import_model(&fixture, dir.path(), "anchors_cols");
    apply_ops(
        &model_id,
        vec![SpreadsheetModelOperation::InsertCols {
            sheet_name: "Data".to_string(),
            col: 1,
            count: 1,
        }],
    );
    let export_path = dir.path().join("anchors_cols_export.xlsx");
    let (_, message) = export_model(&model_id, &export_path);
    assert!(message.contains("Lossless in-place export"), "{message}");

    let comments = zip_entry_text(&export_path, "xl/comments1.xml");
    assert!(comments.contains(r#"<comment ref="C7""#), "{comments}");
    let vml_part = "xl/drawings/vmlDrawing1.vml";
    let anchor = |path: &Path| -> Vec<i64> {
        let vml = zip_entry_text(path, vml_part);
        let start = vml.find("<x:Anchor>").expect("a note anchor") + "<x:Anchor>".len();
        let end = start + vml[start..].find("</x:Anchor>").expect("a closed anchor");
        vml[start..end]
            .split(',')
            .map(|value| value.trim().parse().unwrap())
            .collect()
    };
    let (before, after) = (anchor(&fixture), anchor(&export_path));
    assert_eq!(after.len(), 8, "{after:?}");
    for (index, (old, new)) in before.iter().zip(&after).enumerate() {
        let shift = i64::from(matches!(index, 0 | 4));
        assert_eq!(
            *new,
            old + shift,
            "anchor field {index}: {before:?} -> {after:?}"
        );
    }
    let vml = zip_entry_text(&export_path, vml_part);
    assert!(vml.contains("<x:Column>2</x:Column>"), "{vml}");
    assert!(vml.contains("<x:Row>6</x:Row>"), "{vml}");
}

/// A cell-only edit moves nothing: the worksheet tail and both note parts
/// stay byte-identical.
#[test]
fn zip_surgery_cell_edit_keeps_the_anchor_tail_and_note_parts_byte_identical() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = write_anchor_fixture(dir.path(), false);
    let (_, model_id) = import_model(&fixture, dir.path(), "anchors_cell_edit");
    edit_cell(&model_id, "Data", "A1", json!(42));
    let export_path = dir.path().join("anchors_cell_edit_export.xlsx");
    let (_, message) = export_model(&model_id, &export_path);
    assert!(message.contains("Lossless in-place export"), "{message}");

    let tail = |path: &Path| {
        let sheet_xml = zip_entry_text(path, "xl/worksheets/sheet1.xml");
        let start = sheet_xml.find("</sheetData>").expect("a sheetData element");
        sheet_xml[start..].to_string()
    };
    assert_eq!(tail(&fixture), tail(&export_path));
    for part in ["xl/comments1.xml", "xl/drawings/vmlDrawing1.vml"] {
        assert_eq!(
            zip_entry_bytes(&fixture, part),
            zip_entry_bytes(&export_path, part),
            "{part}"
        );
    }
}

/// A conditional format whose formula references cells, and a defined name
/// on the moved sheet, stay at their original coordinates: surgery still
/// publishes, and the message names what stayed instead of "Lossless".
#[test]
fn zip_surgery_names_kept_formula_rules_and_defined_names_in_its_message() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = write_anchor_fixture(dir.path(), true);
    let (_, model_id) = import_model(&fixture, dir.path(), "anchors_kept");
    apply_ops(
        &model_id,
        vec![SpreadsheetModelOperation::InsertRows {
            sheet_name: "Data".to_string(),
            row: 1,
            count: 1,
        }],
    );
    let export_path = dir.path().join("anchors_kept_export.xlsx");
    let (_, message) = export_model(&model_id, &export_path);
    assert!(!message.contains("Lossless"), "{message}");
    for named in [
        "In-place export with kept anchors",
        "conditional formatting whose rules reference cells on 'Data' (C2:C5)",
        "a defined name, print area, or print titles on 'Data' (Sales)",
    ] {
        assert!(message.contains(named), "{named}: {message}");
    }
    let sheet_xml = zip_entry_text(&export_path, "xl/worksheets/sheet1.xml");
    for expected in [
        r#"<conditionalFormatting sqref="C2:C5">"#,
        r#"<conditionalFormatting sqref="A3:A6">"#,
    ] {
        assert!(sheet_xml.contains(expected), "{expected}: {sheet_xml}");
    }
}

/// Copy a package with each part's bytes passed through `edit`.
fn rewrite_package(source: &Path, target: &Path, edit: impl Fn(&str, Vec<u8>) -> Vec<u8>) {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(source).unwrap()).unwrap();
    let mut writer = zip::ZipWriter::new(std::fs::File::create(target).unwrap());
    let options = zip::write::SimpleFileOptions::default();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).unwrap();
        let name = entry.name().unwrap().into_owned();
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        let bytes = edit(&name, bytes);
        writer.start_file(name, options).unwrap();
        writer.write_all(&bytes).unwrap();
    }
    writer.finish().unwrap();
}

fn insert_rows(sheet: &str, row: u32, count: u32) -> SpreadsheetModelOperation {
    SpreadsheetModelOperation::InsertRows {
        sheet_name: sheet.to_string(),
        row,
        count,
    }
}

/// A range folds through the ledger's steps one at a time, as in Excel.
/// Rows inserted inside the conditional format (A2:A5 becomes A2:A7) and
/// then rows deleted from its top leave A2:A5, and the merge on the deleted
/// rows drops.
#[test]
fn zip_surgery_folds_ranges_through_each_structural_step() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = write_anchor_fixture(dir.path(), false);
    let (_, model_id) = import_model(&fixture, dir.path(), "anchors_steps");
    apply_ops(
        &model_id,
        vec![
            insert_rows("Data", 4, 2),
            SpreadsheetModelOperation::DeleteRows {
                sheet_name: "Data".to_string(),
                row: 2,
                count: 2,
            },
        ],
    );
    let export_path = dir.path().join("anchors_steps_export.xlsx");
    let (_, message) = export_model(&model_id, &export_path);
    assert!(message.contains("Lossless in-place export"), "{message}");
    let sheet_xml = zip_entry_text(&export_path, "xl/worksheets/sheet1.xml");
    assert!(
        sheet_xml.contains(r#"<conditionalFormatting sqref="A2:A5">"#),
        "{sheet_xml}"
    );
    assert!(!sheet_xml.contains("<mergeCell "), "{sheet_xml}");
    match openpyxl_anchors(&export_path, "Data") {
        Some(Ok(report)) => assert_eq!(report, "merged=;cf=A2:A5;dv=B4;links=D6;notes=B7"),
        Some(Err(stderr)) => panic!("openpyxl failed on the remapped export: {stderr}"),
        None => eprintln!("openpyxl unavailable; skipping the anchor read-back"),
    }
}

/// A whole-column conditional format (`sqref="A:A"`, common in real
/// workbooks) moves with an inserted column instead of blocking the export
/// into a lossy rebuild.
#[test]
fn zip_surgery_moves_whole_column_conditional_formats() {
    let dir = tempfile::tempdir().unwrap();
    let written = write_anchor_fixture(dir.path(), false);
    let fixture = dir.path().join("whole_column.xlsx");
    rewrite_package(&written, &fixture, |name, bytes| {
        if name != "xl/worksheets/sheet1.xml" {
            return bytes;
        }
        let xml = String::from_utf8(bytes).unwrap();
        assert!(xml.contains(r#"sqref="A2:A5""#), "{xml}");
        xml.replace(r#"sqref="A2:A5""#, r#"sqref="A:A""#)
            .into_bytes()
    });
    let (_, model_id) = import_model(&fixture, dir.path(), "anchors_whole_column");
    apply_ops(
        &model_id,
        vec![SpreadsheetModelOperation::InsertCols {
            sheet_name: "Data".to_string(),
            col: 1,
            count: 1,
        }],
    );
    let export_path = dir.path().join("anchors_whole_column_export.xlsx");
    let (_, message) = export_model(&model_id, &export_path);
    assert!(message.contains("Lossless in-place export"), "{message}");
    let sheet_xml = zip_entry_text(&export_path, "xl/worksheets/sheet1.xml");
    assert!(
        sheet_xml.contains(r#"<conditionalFormatting sqref="B:B">"#),
        "{sheet_xml}"
    );
}

/// Anchors on a sheet that did not move go stale when they point
/// into one that did. A validation list, a conditional format, and an
/// internal hyperlink on 'Form' name cells on 'Lists'; inserting a row on
/// 'Lists' keeps them as written and names each one.
#[test]
fn zip_surgery_names_anchors_on_other_sheets_that_point_into_a_moved_sheet() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = dir.path().join("cross_sheet.xlsx");
    let mut workbook = Workbook::new();
    let lists = workbook.add_worksheet().set_name("Lists").unwrap();
    for row in 0..4u32 {
        lists.write_number(row, 0, f64::from(row)).unwrap();
    }
    let form = workbook.add_worksheet().set_name("Form").unwrap();
    form.write_string(0, 0, "Pick").unwrap();
    let list =
        rust_xlsxwriter::DataValidation::new().allow_list_formula(Formula::new("=Lists!$A$2:$A$4"));
    form.add_data_validation(1, 0, 1, 0, &list).unwrap();
    let flagged = rust_xlsxwriter::ConditionalFormatFormula::new()
        .set_rule("=Lists!$A2>1")
        .set_format(Format::new().set_bold());
    form.add_conditional_format(1, 1, 3, 1, &flagged).unwrap();
    form.write_url(0, 2, "internal:Lists!A2").unwrap();
    workbook.save(&fixture).unwrap();

    let (_, model_id) = import_model(&fixture, dir.path(), "cross_sheet");
    apply_ops(&model_id, vec![insert_rows("Lists", 1, 1)]);
    let export_path = dir.path().join("cross_sheet_export.xlsx");
    let (_, message) = export_model(&model_id, &export_path);
    assert!(!message.contains("Lossless"), "{message}");
    for named in [
        "a rule or extension formula pointing into a moved sheet on 'Form' (Lists!$A$2:$A$4)",
        "a rule or extension formula pointing into a moved sheet on 'Form' (Lists!$A2>1)",
        "a hyperlink target inside the workbook on 'Form'",
    ] {
        assert!(message.contains(named), "{named}: {message}");
    }
}

/// A chart the model does not hold (a radar chart here) is not
/// chart-owned: a row inserted above it leaves its anchor and series where
/// they were, and the message names it instead of claiming "Lossless".
#[test]
fn zip_surgery_names_charts_the_model_does_not_hold() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = dir.path().join("radar.xlsx");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet().set_name("Data").unwrap();
    for row in 0..5u32 {
        sheet.write_number(row, 0, f64::from(row + 1)).unwrap();
    }
    let mut chart = rust_xlsxwriter::Chart::new(rust_xlsxwriter::ChartType::Radar);
    chart.add_series().set_values("Data!$A$1:$A$5");
    sheet.insert_chart(1, 3, &chart).unwrap();
    workbook.save(&fixture).unwrap();

    let (_, model_id) = import_model(&fixture, dir.path(), "radar");
    apply_ops(&model_id, vec![insert_rows("Data", 1, 1)]);
    let export_path = dir.path().join("radar_export.xlsx");
    let (_, message) = export_model(&model_id, &export_path);
    let named =
        "a chart position or data range GlassWork does not model on 'Data' (xl/charts/chart1.xml)";
    assert!(message.contains(named), "{message}");
    assert_eq!(
        zip_entry_bytes(&fixture, "xl/drawings/drawing1.xml"),
        zip_entry_bytes(&export_path, "xl/drawings/drawing1.xml"),
        "the unmodeled chart keeps its anchor"
    );
}

/// .NET writers (EPPlus, ...) put a UTF-8 BOM on the VML part, and
/// sometimes on the comments part. Notes still move with exact spans, and
/// both parts keep their BOM.
#[test]
fn zip_surgery_moves_notes_in_parts_with_a_byte_order_mark() {
    let dir = tempfile::tempdir().unwrap();
    let written = write_anchor_fixture(dir.path(), false);
    let fixture = dir.path().join("bom_notes.xlsx");
    let note_parts = ["xl/comments1.xml", "xl/drawings/vmlDrawing1.vml"];
    rewrite_package(&written, &fixture, |name, bytes| {
        if note_parts.contains(&name) {
            [&[0xEF_u8, 0xBB, 0xBF][..], &bytes[..]].concat()
        } else {
            bytes
        }
    });
    let (_, model_id) = import_model(&fixture, dir.path(), "bom_notes");
    apply_ops(&model_id, vec![insert_rows("Data", 1, 2)]);
    let export_path = dir.path().join("bom_notes_export.xlsx");
    let (_, message) = export_model(&model_id, &export_path);
    assert!(message.contains("Lossless in-place export"), "{message}");
    let comments = zip_entry_text(&export_path, "xl/comments1.xml");
    assert!(comments.starts_with('\u{feff}'), "{comments}");
    assert!(comments.contains(r#"<comment ref="B9""#), "{comments}");
    let vml = zip_entry_text(&export_path, "xl/drawings/vmlDrawing1.vml");
    assert!(vml.starts_with('\u{feff}'), "{vml}");
    assert!(vml.contains("<x:Row>8</x:Row>"), "{vml}");
    assert!(vml.contains("<x:Column>1</x:Column>"), "{vml}");
    match openpyxl_anchors(&export_path, "Data") {
        Some(Ok(report)) => assert!(report.ends_with("notes=B9"), "{report}"),
        Some(Err(stderr)) => panic!("openpyxl failed on the remapped export: {stderr}"),
        None => eprintln!("openpyxl unavailable; skipping the anchor read-back"),
    }
}

/// openpyxl writes (and rewrites Excel's) note shapes without
/// `<x:Anchor>`. The comment and the shape's row and column still move.
#[test]
fn zip_surgery_moves_note_shapes_without_an_anchor() {
    let dir = tempfile::tempdir().unwrap();
    let written = write_anchor_fixture(dir.path(), false);
    let fixture = dir.path().join("anchorless_notes.xlsx");
    rewrite_package(&written, &fixture, |name, bytes| {
        if name != "xl/drawings/vmlDrawing1.vml" {
            return bytes;
        }
        let mut vml = String::from_utf8(bytes).unwrap();
        let start = vml.find("<x:Anchor>").expect("a note anchor");
        let end = vml.find("</x:Anchor>").expect("a closed anchor") + "</x:Anchor>".len();
        vml.replace_range(start..end, "");
        vml.into_bytes()
    });
    let (_, model_id) = import_model(&fixture, dir.path(), "anchorless_notes");
    apply_ops(&model_id, vec![insert_rows("Data", 1, 2)]);
    let export_path = dir.path().join("anchorless_notes_export.xlsx");
    let (_, message) = export_model(&model_id, &export_path);
    assert!(message.contains("Lossless in-place export"), "{message}");
    let comments = zip_entry_text(&export_path, "xl/comments1.xml");
    assert!(comments.contains(r#"<comment ref="B9""#), "{comments}");
    let vml = zip_entry_text(&export_path, "xl/drawings/vmlDrawing1.vml");
    assert!(vml.contains("<x:Row>8</x:Row>"), "{vml}");
    assert!(!vml.contains("<x:Anchor>"), "{vml}");
}

/// A table the edit cannot reach (a column inserted to its right, rows
/// deleted below it) does not force a rebuild: the export patches in place,
/// claims "Lossless", and leaves the table part byte-identical.
#[test]
fn zip_surgery_keeps_tables_the_edit_cannot_reach() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = dir.path().join("table.xlsx");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet().set_name("Sales").unwrap();
    for row in 1..12u32 {
        for col in 0..6u16 {
            sheet
                .write_number(row, col, f64::from(row * 10 + u32::from(col)))
                .unwrap();
        }
    }
    sheet
        .add_table(0, 0, 4, 3, &rust_xlsxwriter::Table::new())
        .unwrap();
    workbook.save(&fixture).unwrap();

    let (_, model_id) = import_model(&fixture, dir.path(), "table");
    apply_ops(
        &model_id,
        vec![
            SpreadsheetModelOperation::InsertCols {
                sheet_name: "Sales".to_string(),
                col: 6,
                count: 1,
            },
            SpreadsheetModelOperation::DeleteRows {
                sheet_name: "Sales".to_string(),
                row: 9,
                count: 2,
            },
        ],
    );
    let export_path = dir.path().join("table_export.xlsx");
    let (_, message) = export_model(&model_id, &export_path);
    assert!(message.starts_with("Lossless in-place export"), "{message}");
    assert_eq!(
        zip_entry_bytes(&fixture, "xl/tables/table1.xml"),
        zip_entry_bytes(&export_path, "xl/tables/table1.xml"),
        "the untouched table passes through"
    );
}

/// A text box on 'Form' showing a cell of 'Lists' goes stale when rows move
/// on 'Lists': the export keeps the link as written and names it instead of
/// claiming "Lossless".
#[test]
fn zip_surgery_names_shape_cell_links_into_a_moved_sheet() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = dir.path().join("linked.xlsx");
    let mut workbook = Workbook::new();
    let lists = workbook.add_worksheet().set_name("Lists").unwrap();
    for row in 0..4u32 {
        lists.write_number(row, 0, f64::from(row)).unwrap();
    }
    let form = workbook.add_worksheet().set_name("Form").unwrap();
    form.write_string(0, 0, "Total").unwrap();
    let text_box = rust_xlsxwriter::Shape::textbox().set_text_link("=Lists!$A$3");
    form.insert_shape(2, 1, &text_box).unwrap();
    workbook.save(&fixture).unwrap();

    let (_, model_id) = import_model(&fixture, dir.path(), "linked");
    apply_ops(&model_id, vec![insert_rows("Lists", 1, 1)]);
    let export_path = dir.path().join("linked_export.xlsx");
    let (_, message) = export_model(&model_id, &export_path);
    let named = "a control or shape linked to moved cells on 'Form' \
                 (xl/drawings/drawing1.xml textlink=Lists!$A$3)";
    assert!(message.contains(named), "{message}");
    assert_eq!(
        zip_entry_bytes(&fixture, "xl/drawings/drawing1.xml"),
        zip_entry_bytes(&export_path, "xl/drawings/drawing1.xml"),
        "the link stays as written"
    );
}

/// "Chart-owned" means a chart a live model row moves, not any chart of a
/// kind GlassWork models. This harness creates the model without its
/// imported charts (as a compatibility import does), so no row moves the
/// column chart: the chart path leaves it where it was, and the export names
/// it just like the radar chart it cannot model at all.
#[test]
fn zip_surgery_names_charts_no_model_row_moves() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = dir.path().join("two_charts.xlsx");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet().set_name("Data").unwrap();
    for row in 0..5u32 {
        sheet.write_number(row, 0, f64::from(row + 1)).unwrap();
    }
    let mut column = rust_xlsxwriter::Chart::new(rust_xlsxwriter::ChartType::Column);
    column.add_series().set_values("Data!$A$1:$A$5");
    sheet.insert_chart(1, 3, &column).unwrap();
    let mut radar = rust_xlsxwriter::Chart::new(rust_xlsxwriter::ChartType::Radar);
    radar.add_series().set_values("Data!$A$1:$A$5");
    sheet.insert_chart(20, 3, &radar).unwrap();
    workbook.save(&fixture).unwrap();

    let (_, model_id) = import_model(&fixture, dir.path(), "two_charts");
    apply_ops(&model_id, vec![insert_rows("Data", 1, 1)]);
    let export_path = dir.path().join("two_charts_export.xlsx");
    let (_, message) = export_model(&model_id, &export_path);
    for chart in ["(xl/charts/chart1.xml)", "(xl/charts/chart2.xml)"] {
        assert!(message.contains(chart), "{chart}: {message}");
    }
    assert_eq!(
        zip_entry_bytes(&fixture, "xl/drawings/drawing1.xml"),
        zip_entry_bytes(&export_path, "xl/drawings/drawing1.xml"),
        "neither chart moved"
    );
}
