//! Export fidelity on the app's own path: the streaming import, op-ledger
//! batches, the in-place (surgery) export, and the streaming import again.
//! Every exported package must pass the part check Office readers need
//! (`ooxml::xml_part_problem`: well-formed, legal characters, bound
//! prefixes), and loads in openpyxl where python3 has it. Set
//! `GLASSWORK_FIDELITY_OUT_DIR` to keep each export for outside checkers
//! (LibreOffice, Excel).
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use rust_xlsxwriter::{Chart, ChartFormat, ChartSolidFill, ChartType, Format, Note, Workbook};
use serde_json::json;
use tempfile::tempdir;

use crate::spreadsheet::operation::SpreadsheetOperationContext;
use crate::spreadsheet::ops::{SpreadsheetCellEdit, SpreadsheetModelOperation};
use crate::spreadsheet::{apply_operations, evict_session, export_model_xlsx};
use crate::storage::db::init_with_connection;
use crate::storage::spreadsheet_model::{list_model_charts, query_model};

fn import(dir: &Path, source: &Path) -> String {
    let _ = init_with_connection(rusqlite::Connection::open_in_memory().unwrap());
    crate::spreadsheet::import_spreadsheet_file_streaming(
        crate::spreadsheet::SpreadsheetFileImportRequest {
            model_root: &dir.join("models"),
            path: source,
            project_id: None,
            session_id: None,
            title: "Fidelity".into(),
        },
        &SpreadsheetOperationContext::default(),
    )
    .unwrap()
    .expect("xlsx takes the streaming import")
    .model_id
}

/// Export through the UI's path and require a package every reader accepts.
fn export(model_id: &str, path: &Path) -> String {
    let message = export_model_xlsx(model_id, None, path, false).unwrap();
    assert_strict_package(path);
    keep_for_outside_checkers(path);
    message
}

/// Copy `path` to `GLASSWORK_FIDELITY_OUT_DIR`, when it is set.
fn keep_for_outside_checkers(path: &Path) {
    if let Some(dir) = std::env::var_os("GLASSWORK_FIDELITY_OUT_DIR") {
        let name = path.file_name().unwrap().to_string_lossy();
        let parent = path
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_string_lossy();
        let parent = parent.trim_start_matches('.');
        std::fs::copy(path, PathBuf::from(dir).join(format!("{parent}-{name}"))).unwrap();
    }
}

fn assert_strict_package(path: &Path) {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).unwrap();
        let name = entry.name().unwrap().into_owned();
        if !(name.ends_with(".xml") || name.ends_with(".rels")) {
            continue;
        }
        let mut xml = String::new();
        entry.read_to_string(&mut xml).unwrap();
        if let Some(problem) = crate::ooxml::xml_part_problem(&xml) {
            panic!(
                "{}: part {name} is not readable XML: {problem}",
                path.display()
            );
        }
    }
}

fn part(path: &Path, name: &str) -> String {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    crate::ooxml::zip_text(&mut archive, name).unwrap()
}

fn part_names(path: &Path) -> Vec<String> {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    crate::ooxml::zip_names(&mut archive).unwrap()
}

fn has_part(path: &Path, name: &str) -> bool {
    part_names(path).iter().any(|part| part == name)
}

fn replace_parts(path: &Path, parts: Vec<(&str, String)>) {
    crate::ooxml::rewrite_zip_with_replacements(
        path,
        path,
        parts
            .into_iter()
            .map(|(name, xml)| (name.to_string(), xml.into_bytes()))
            .collect(),
    )
    .unwrap();
}

/// `Sheet!A1` -> (display value, formula) of every projected cell.
fn projected(model_id: &str) -> BTreeMap<String, (String, Option<String>)> {
    let result = query_model(
        model_id,
        "SELECT sheet_name, cell_ref, COALESCE(display_value, ''), formula FROM cells",
        100_000,
    )
    .unwrap();
    result
        .rows
        .into_iter()
        .map(|row| {
            let text = |index: usize| row[index].as_str().map(str::to_string);
            (
                format!("{}!{}", text(0).unwrap(), text(1).unwrap()),
                (text(2).unwrap_or_default(), text(3)),
            )
        })
        .collect()
}

fn reimported(dir: &Path, path: &Path) -> BTreeMap<String, (String, Option<String>)> {
    let model_id = import(&dir.join("reimport"), path);
    let cells = projected(&model_id);
    evict_session(&model_id);
    cells
}

/// Run `body` after `wb = openpyxl.load_workbook(path, ...)`; its stdout,
/// or `None` when python3 or openpyxl is missing. A load failure panics.
fn openpyxl(path: &Path, load_options: &str, body: &str) -> Option<String> {
    let script = format!(
        "import openpyxl\nwb = openpyxl.load_workbook(r'''{}'''{load_options})\n{body}",
        path.display()
    );
    let output = std::process::Command::new("python3")
        .arg("-c")
        .arg(&script)
        .output()
        .ok()?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    if stderr.contains("ModuleNotFoundError") {
        return None;
    }
    assert!(
        output.status.success(),
        "openpyxl rejected {}: {stderr}",
        path.display()
    );
    Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn text(cell: &str, value: &str) -> SpreadsheetCellEdit {
    SpreadsheetCellEdit {
        cell_ref: cell.into(),
        value: Some(json!(value)),
        formula: None,
        cached_value_type: None,
        number_format: None,
    }
}

fn formula(cell: &str, formula: &str) -> SpreadsheetCellEdit {
    SpreadsheetCellEdit {
        cell_ref: cell.into(),
        value: None,
        formula: Some(formula.into()),
        cached_value_type: None,
        number_format: None,
    }
}

fn set_cells(sheet: &str, cells: Vec<SpreadsheetCellEdit>) -> SpreadsheetModelOperation {
    SpreadsheetModelOperation::SetCells {
        sheet_name: sheet.into(),
        cells,
    }
}

fn rename(old: &str, new: &str) -> SpreadsheetModelOperation {
    SpreadsheetModelOperation::RenameSheet {
        old: old.into(),
        new: new.into(),
    }
}

fn insert_rows(sheet: &str, row: u32, count: u32) -> SpreadsheetModelOperation {
    SpreadsheetModelOperation::InsertRows {
        sheet_name: sheet.into(),
        row,
        count,
    }
}

fn add_comment(sheet: &str, cell: &str, body: &str) -> SpreadsheetModelOperation {
    SpreadsheetModelOperation::AddComment {
        sheet: sheet.into(),
        cell: cell.into(),
        body: body.into(),
        author: Some("Jon".into()),
    }
}

fn apply(model_id: &str, operations: Vec<SpreadsheetModelOperation>) {
    apply_operations(model_id, "user", operations).unwrap();
}

fn lossless(message: &str) -> bool {
    message.starts_with("Lossless in-place export")
}

/// Saved in place, and claiming neither losslessness nor byte-for-byte.
fn in_place_not_lossless(message: &str) -> bool {
    message.starts_with("In-place export")
        && !message.contains("Lossless")
        && !message.contains("byte-for-byte")
}

/// The `<c r="REF" ...>...</c>` element of one cell, as written.
fn cell_xml<'x>(sheet_xml: &'x str, reference: &str) -> &'x str {
    let start = sheet_xml
        .find(&format!("<c r=\"{reference}\""))
        .unwrap_or_else(|| panic!("no cell {reference} in {sheet_xml}"));
    let rest = &sheet_xml[start..];
    let tag_end = rest.find('>').unwrap();
    if rest.as_bytes()[tag_end - 1] == b'/' {
        return &rest[..=tag_end];
    }
    &rest[..rest.find("</c>").unwrap() + "</c>".len()]
}

fn shared_string_items(sst: &str) -> Vec<&str> {
    let mut items = Vec::new();
    let mut rest = sst;
    while let Some(start) = rest.find("<si>") {
        let end = rest[start..].find("</si>").unwrap() + start + "</si>".len();
        items.push(&rest[start..end]);
        rest = &rest[end..];
    }
    items
}

fn cell_value(cell: &str) -> &str {
    let start = cell.find("<v>").unwrap() + 3;
    &cell[start..start + cell[start..].find("</v>").unwrap()]
}

// ── Control characters and ST_Xstring escapes ──────────────────────

/// Cell text with a character XML 1.0 forbids (a PowerPoint soft return
/// pasted as U+000B, a CHAR(11) result) used to be written raw: the part
/// stopped being XML, LibreOffice dropped the cell and openpyxl refused the
/// file. It is written as Excel writes it, `_xHHHH_`, and read back exactly
/// on both string tables (shared strings and inline strings).
#[test]
fn control_characters_export_as_excel_escapes_and_read_back_exactly() {
    for shared_strings in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("notes.xlsx");
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet().set_name("Notes").unwrap();
        if shared_strings {
            sheet.write_string(0, 0, "Header").unwrap();
        } else {
            sheet.write_number(0, 0, 1.0).unwrap();
        }
        workbook.save(&source).unwrap();
        assert_eq!(has_part(&source, "xl/sharedStrings.xml"), shared_strings);
        let model_id = import(dir.path(), &source);
        let typed = [
            ("A2", "Slide text\u{B}second line"),
            ("A3", "line1\r\nline2"),
            ("A4", "literal _x0041_ and _x005F_ stay"),
            ("A5", "\u{1}\u{1F}"),
        ];
        let mut edits: Vec<_> = typed
            .iter()
            .map(|(cell, value)| text(cell, value))
            .collect();
        edits.push(formula("A6", "=\"line\"&CHAR(11)&\"two\""));
        apply(&model_id, vec![set_cells("Notes", edits)]);
        let output = dir.path().join("controls.xlsx");
        let message = export(&model_id, &output);
        assert!(lossless(&message), "{message}");

        let strings = if shared_strings {
            part(&output, "xl/sharedStrings.xml")
        } else {
            part(&output, "xl/worksheets/sheet1.xml")
        };
        for escaped in [
            "Slide text_x000B_second line",
            "line1_x000D_\nline2",
            "literal _x005F_x0041_ and _x005F_x005F_ stay",
            "_x0001__x001F_",
        ] {
            assert!(strings.contains(escaped), "{escaped} in {strings}");
        }
        let sheet_xml = part(&output, "xl/worksheets/sheet1.xml");
        assert!(
            cell_xml(&sheet_xml, "A6").contains("<v>line_x000B_two</v>"),
            "{sheet_xml}"
        );

        let cells = reimported(dir.path(), &output);
        for (cell, value) in typed {
            assert_eq!(cells[&format!("Notes!{cell}")].0, value, "{cell}");
        }
        assert_eq!(cells["Notes!A6"].0, "line\u{B}two");
        if let Some(loaded) = openpyxl(&output, "", "print(wb['Notes']['A2'].value is not None)") {
            assert_eq!(loaded, "True");
        }
        evict_session(&model_id);
    }
}

/// Excel writes a carriage return as `_x000D_` and literal escape-shaped
/// text with its underscore as `_x005F_`. The import decodes both (the grid
/// used to show the escapes), an untouched string keeps its original item,
/// and the rebuilt workbook no longer double-escapes them.
#[test]
fn excel_string_escapes_decode_on_import_and_survive_both_writers() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("escapes.xlsx");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet().set_name("S").unwrap();
    sheet.write_string(0, 0, "placeholder").unwrap();
    sheet.write_number(0, 1, 1.0).unwrap();
    workbook.save(&source).unwrap();
    let item = "<si><t xml:space=\"preserve\">line1_x000D_\nline2 _x0001_ _x005F_x0041_</t></si>";
    let sst = part(&source, "xl/sharedStrings.xml").replace("<si><t>placeholder</t></si>", item);
    assert!(sst.contains(item), "{sst}");
    let sheet_xml = part(&source, "xl/worksheets/sheet1.xml").replace(
        "</row>",
        "<c r=\"C1\" t=\"inlineStr\"><is><t>i_x000B_j</t></is></c>\
         <c r=\"D1\" t=\"str\"><f>\"x\"&amp;CHAR(11)</f><v>x_x000B_</v></c></row>",
    );
    replace_parts(
        &source,
        vec![
            ("xl/sharedStrings.xml", sst),
            ("xl/worksheets/sheet1.xml", sheet_xml),
        ],
    );
    let model_id = import(dir.path(), &source);
    let cells = projected(&model_id);
    assert_eq!(cells["S!A1"].0, "line1\r\nline2 \u{1} _x0041_");
    assert_eq!(cells["S!C1"].0, "i\u{B}j");
    assert_eq!(cells["S!D1"].0, "x\u{B}");

    apply(&model_id, vec![set_cells("S", vec![text("B2", "edit")])]);
    let patched = dir.path().join("patched.xlsx");
    let message = export(&model_id, &patched);
    assert!(lossless(&message), "{message}");
    let exported = part(&patched, "xl/sharedStrings.xml");
    assert_eq!(shared_string_items(&exported)[0], item, "{exported}");
    let patched_sheet = part(&patched, "xl/worksheets/sheet1.xml");
    assert_eq!(cell_value(cell_xml(&patched_sheet, "A1")), "0");
    // The untouched inline string keeps its item, escape included.
    assert_eq!(
        cell_xml(&patched_sheet, "C1"),
        "<c r=\"C1\" t=\"inlineStr\"><is><t>i_x000B_j</t></is></c>"
    );
    let cells = reimported(dir.path(), &patched);
    assert_eq!(cells["S!A1"].0, "line1\r\nline2 \u{1} _x0041_");
    assert_eq!(cells["S!C1"].0, "i\u{B}j");

    // Exercise the alternate writer while retaining verified provenance.
    let rebuilt = dir.path().join("rebuilt.xlsx");
    super::rebuild_verified_model_for_test(&model_id, &rebuilt);
    assert_strict_package(&rebuilt);
    keep_for_outside_checkers(&rebuilt);
    let rebuilt_strings = part(&rebuilt, "xl/sharedStrings.xml");
    assert!(
        rebuilt_strings.contains("line1_x000D_\nline2 _x0001_ _x005F_x0041_"),
        "{rebuilt_strings}"
    );
    let cells = reimported(dir.path(), &rebuilt);
    assert_eq!(cells["S!A1"].0, "line1\r\nline2 \u{1} _x0041_");
    assert_eq!(cells["S!C1"].0, "i\u{B}j");
    evict_session(&model_id);
}

/// A retained part can already hold a character XML forbids, written raw
/// by an earlier GlassWork export or another app. Surgery keeps original
/// string items and untouched parts byte for byte, so the gate refused the
/// patched shared-string table and the export fell back to a rebuild that
/// drops formatting, without asking. The export writes those characters as
/// Excel's escapes, names the parts it repaired, and stays in place.
#[test]
fn raw_forbidden_characters_in_retained_parts_are_escaped_not_rebuilt() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("raw.xlsx");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet().set_name("S").unwrap();
    sheet
        .write_string_with_format(
            0,
            0,
            "Slide text PLACEHOLDER second",
            &Format::new().set_bold(),
        )
        .unwrap();
    sheet.write_string(1, 0, "other").unwrap();
    workbook
        .set_properties(&rust_xlsxwriter::DocProperties::new().set_title("Deck PLACEHOLDER notes"));
    workbook.save(&source).unwrap();
    let raw = |name: &str| part(&source, name).replace(" PLACEHOLDER ", "\u{B}");
    replace_parts(
        &source,
        vec![
            ("xl/sharedStrings.xml", raw("xl/sharedStrings.xml")),
            ("docProps/core.xml", raw("docProps/core.xml")),
        ],
    );
    let model_id = import(dir.path(), &source);
    assert_eq!(projected(&model_id)["S!A1"].0, "Slide text\u{B}second");
    apply(&model_id, vec![set_cells("S", vec![text("B2", "edit")])]);
    let output = dir.path().join("raw-out.xlsx");
    let message = export(&model_id, &output);
    // In place, with the repair named as an earlier export's is: a repaired
    // part is not byte-for-byte, so the export is not called lossless.
    assert!(in_place_not_lossless(&message), "{message}");
    for repaired in ["xl/sharedStrings.xml", "docProps/core.xml"] {
        assert!(message.contains(repaired), "{message}");
    }
    let strings = part(&output, "xl/sharedStrings.xml");
    assert!(
        strings.contains("<t>Slide text_x000B_second</t>"),
        "{strings}"
    );
    let sheet_xml = part(&output, "xl/worksheets/sheet1.xml");
    let cell = cell_xml(&sheet_xml, "A1");
    assert!(
        cell.ends_with(" t=\"s\"><v>0</v></c>"),
        "the cell keeps its item: {cell}"
    );
    assert!(part(&output, "docProps/core.xml").contains("Deck_x000B_notes"));
    let cells = reimported(dir.path(), &output);
    assert_eq!(cells["S!A1"].0, "Slide text\u{B}second");
    if let Some(loaded) = openpyxl(&output, "", "print(wb['S']['A1'].font.b)") {
        assert_eq!(loaded, "True");
    }
    evict_session(&model_id);
}

/// A model imported before the import decoded `_xHHHH_` holds the escapes
/// as text (`line1_x000D_`), and hydration never re-reads the source. An
/// untouched cell then missed its original string item and was written as
/// a new one with the escape escaped (`_x005F_x000D_`): Excel showed the
/// literal escape where it showed a line break. Untouched cells keep their
/// original item, shared or inline; a cell the ledger wrote with the same
/// text is still written as the literal text it now holds.
#[test]
fn an_older_models_undecoded_text_keeps_its_original_string_item() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("older.xlsx");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet().set_name("S").unwrap();
    sheet.write_string(0, 0, "placeholder").unwrap();
    sheet.write_number(0, 1, 1.0).unwrap();
    workbook.save(&source).unwrap();
    let item = "<si><t xml:space=\"preserve\">line1_x000D_\nline2</t></si>";
    let sst = part(&source, "xl/sharedStrings.xml").replace("<si><t>placeholder</t></si>", item);
    let inline = "<is><t>i_x000B_j</t></is>";
    let sheet_xml = part(&source, "xl/worksheets/sheet1.xml").replace(
        "</row>",
        &format!("<c r=\"C1\" t=\"inlineStr\">{inline}</c></row>"),
    );
    replace_parts(
        &source,
        vec![
            ("xl/sharedStrings.xml", sst),
            ("xl/worksheets/sheet1.xml", sheet_xml),
        ],
    );
    let model_id = import(dir.path(), &source);
    apply(
        &model_id,
        vec![set_cells("S", vec![text("D1", "line1_x000D_\nline2")])],
    );
    // What an older import stored for the two untouched cells.
    evict_session(&model_id);
    let record = crate::storage::spreadsheet_model::get_model_record(&model_id).unwrap();
    let conn = crate::storage::spreadsheet_model::open_duckdb(&record.duckdb_path).unwrap();
    for (cell, raw) in [("A1", "line1_x000D_\nline2"), ("C1", "i_x000B_j")] {
        conn.lock()
            .execute(
                "UPDATE cells SET display_value = ?1, value_json = ?2 WHERE cell_ref = ?3",
                duckdb::params![raw, json!(raw).to_string(), cell],
            )
            .unwrap();
    }
    drop(conn);
    let output = dir.path().join("older-out.xlsx");
    let message = export(&model_id, &output);
    assert!(lossless(&message), "{message}");
    let strings = part(&output, "xl/sharedStrings.xml");
    let items = shared_string_items(&strings);
    assert_eq!(items[0], item, "{strings}");
    let sheet_xml = part(&output, "xl/worksheets/sheet1.xml");
    assert_eq!(cell_value(cell_xml(&sheet_xml, "A1")), "0");
    assert!(
        cell_xml(&sheet_xml, "C1").contains(inline),
        "{}",
        cell_xml(&sheet_xml, "C1")
    );
    // The written cell holds the literal text, and is written as such.
    let written: usize = cell_value(cell_xml(&sheet_xml, "D1")).parse().unwrap();
    assert_eq!(
        items[written], "<si><t>line1_x005F_x000D_\nline2</t></si>",
        "{strings}"
    );
    evict_session(&model_id);
}

// ── Rich text ──────────────────────────────────────────────────────

const RICH_INLINE: &str =
    "<is><r><rPr><b/></rPr><t>rich</t></r><r><t xml:space=\"preserve\"> &amp; bold</t></r></is>";

/// Every modeled sheet is re-serialized on export, and a string cell used
/// to get a new plain string item even when nobody touched it: every run's
/// bold, italic and colour was lost. A cell the ledger did not write keeps
/// its original rich item (shared or inline), also after its row moved.
#[test]
fn untouched_cells_keep_their_rich_text_runs() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("rich.xlsx");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet().set_name("P&L").unwrap();
    let (bold, italic, plain) = (
        Format::new().set_bold(),
        Format::new().set_italic(),
        Format::new(),
    );
    sheet.write_string(0, 0, "Label").unwrap();
    sheet
        .write_rich_string(
            0,
            2,
            &[(&bold, "P "), (&italic, "& L"), (&plain, " <total>")],
        )
        .unwrap();
    sheet.write_number(4, 1, 5.0).unwrap();
    workbook.save(&source).unwrap();
    let original_sheet = part(&source, "xl/worksheets/sheet1.xml").replace(
        "</sheetData>",
        &format!("<row r=\"8\"><c r=\"C8\" t=\"inlineStr\">{RICH_INLINE}</c></row></sheetData>"),
    );
    replace_parts(
        &source,
        vec![("xl/worksheets/sheet1.xml", original_sheet.clone())],
    );
    let rich_index = cell_value(cell_xml(&original_sheet, "C1")).to_string();
    let original_sst = part(&source, "xl/sharedStrings.xml");
    let rich_item = shared_string_items(&original_sst)[rich_index.parse::<usize>().unwrap()];
    assert!(rich_item.contains("<r>"), "{rich_item}");

    let model_id = import(dir.path(), &source);
    assert_eq!(projected(&model_id)["P&L!C1"].0, "P & L <total>");
    apply(&model_id, vec![set_cells("P&L", vec![text("B5", "6")])]);
    let output = dir.path().join("rich-edit.xlsx");
    let message = export(&model_id, &output);
    assert!(lossless(&message), "{message}");
    let sheet_xml = part(&output, "xl/worksheets/sheet1.xml");
    let c1 = cell_xml(&sheet_xml, "C1");
    assert!(
        c1.contains("t=\"s\"") && cell_value(c1) == rich_index,
        "{c1}"
    );
    let sst = part(&output, "xl/sharedStrings.xml");
    assert_eq!(
        shared_string_items(&sst)[rich_index.parse::<usize>().unwrap()],
        rich_item
    );
    assert!(
        cell_xml(&sheet_xml, "C8").contains(RICH_INLINE),
        "{sheet_xml}"
    );
    if let Some(kinds) = openpyxl(
        &output,
        ", rich_text=True",
        "ws = wb['P&L']\nprint(type(ws['C1'].value).__name__, type(ws['C8'].value).__name__)",
    ) {
        assert_eq!(kinds, "CellRichText CellRichText");
    }
    let cells = reimported(dir.path(), &output);
    assert_eq!(cells["P&L!C1"].0, "P & L <total>");
    assert_eq!(cells["P&L!C8"].0, "rich & bold");

    // A moved row carries its runs; a cell the user retyped is plain, as in
    // Excel, while the rich item keeps its slot.
    apply(&model_id, vec![insert_rows("P&L", 3, 1)]);
    apply(&model_id, vec![set_cells("P&L", vec![text("C1", "Flat")])]);
    let moved = dir.path().join("rich-moved.xlsx");
    let message = export(&model_id, &moved);
    assert!(lossless(&message), "{message}");
    let sheet_xml = part(&moved, "xl/worksheets/sheet1.xml");
    assert!(
        cell_xml(&sheet_xml, "C9").contains(RICH_INLINE),
        "{sheet_xml}"
    );
    let c1 = cell_xml(&sheet_xml, "C1");
    let sst = part(&moved, "xl/sharedStrings.xml");
    let items = shared_string_items(&sst);
    assert_eq!(
        items[cell_value(c1).parse::<usize>().unwrap()],
        "<si><t>Flat</t></si>"
    );
    assert_eq!(items[rich_index.parse::<usize>().unwrap()], rich_item);

    // Retyping the same text is still a write: Excel drops the runs too.
    apply(
        &model_id,
        vec![set_cells("P&L", vec![text("C9", "rich & bold")])],
    );
    let retyped = dir.path().join("rich-retyped.xlsx");
    export(&model_id, &retyped);
    let c9 = cell_xml(&part(&retyped, "xl/worksheets/sheet1.xml"), "C9").to_string();
    assert!(c9.contains("t=\"s\"") && !c9.contains("<is>"), "{c9}");
    evict_session(&model_id);
}

// ── Sheet renames ──────────────────────────────────────────────────

const RENAME_RULES: &str = "<conditionalFormatting sqref=\"B1\"><cfRule type=\"expression\" \
     priority=\"1\"><formula>Data!$A$1&gt;3</formula></cfRule></conditionalFormatting>\
     <dataValidations count=\"1\"><dataValidation type=\"list\" allowBlank=\"1\" sqref=\"C1\">\
     <formula1>Data!$A$1:$A$2</formula1></dataValidation></dataValidations>\
     <hyperlinks><hyperlink ref=\"D1\" location=\"Data!A1\" display=\"go\"/></hyperlinks>";

const PIVOT_CACHE: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
     <pivotCacheDefinition xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" \
     refreshOnLoad=\"1\"><cacheSource type=\"worksheet\"><worksheetSource ref=\"A1:A2\" \
     sheet=\"Data\"/></cacheSource><cacheFields count=\"1\"><cacheField name=\"v\" \
     numFmtId=\"0\"><sharedItems/></cacheField></cacheFields></pivotCacheDefinition>";

/// Sheets `Data` and `Other`: a defined name, a sheet-scoped name and a name
/// that uses it, a cross-sheet formula, a conditional format, a validation
/// list, an internal hyperlink, a radar chart (one GlassWork does not
/// model) and a pivot cache source, all pointing at `Data`.
fn write_rename_fixture(path: &Path) {
    let mut workbook = Workbook::new();
    let data = workbook.add_worksheet().set_name("Data").unwrap();
    data.write_number(0, 0, 1.0).unwrap();
    data.write_number(1, 0, 5.0).unwrap();
    let other = workbook.add_worksheet().set_name("Other").unwrap();
    other.write_formula(0, 0, "=SUM(Data!A1:A2)").unwrap();
    let mut radar = Chart::new(ChartType::Radar);
    radar.add_series().set_values(("Data", 0, 0, 1, 0));
    other.insert_chart(4, 4, &radar).unwrap();
    workbook.define_name("Rev", "=Data!$A$1:$A$2").unwrap();
    workbook.define_name("Data!Local", "=Data!$A$2").unwrap();
    workbook.define_name("UsesLocal", "=Data!Local*2").unwrap();
    workbook.save(path).unwrap();
    let other_xml = part(path, "xl/worksheets/sheet2.xml");
    let other_xml = other_xml.replacen("<pageMargins", &format!("{RENAME_RULES}<pageMargins"), 1);
    let rels = part(path, "xl/_rels/workbook.xml.rels").replace(
        "</Relationships>",
        "<Relationship Id=\"rId90\" Type=\"http://schemas.openxmlformats.org/officeDocument/\
         2006/relationships/pivotCacheDefinition\" Target=\"pivotCache/pivotCacheDefinition1.xml\"/>\
         </Relationships>",
    );
    let types = part(path, "[Content_Types].xml").replace(
        "</Types>",
        "<Override PartName=\"/xl/pivotCache/pivotCacheDefinition1.xml\" ContentType=\
         \"application/vnd.openxmlformats-officedocument.spreadsheetml.pivotCacheDefinition+xml\"/>\
         </Types>",
    );
    replace_parts(
        path,
        vec![
            ("xl/worksheets/sheet2.xml", other_xml),
            ("xl/_rels/workbook.xml.rels", rels),
            ("[Content_Types].xml", types),
            (
                "xl/pivotCache/pivotCacheDefinition1.xml",
                PIVOT_CACHE.into(),
            ),
        ],
    );
}

fn chart_part_mentioning(path: &Path, needle: &str) -> String {
    part_names(path)
        .into_iter()
        .filter(|name| {
            name.strip_prefix("xl/charts/chart")
                .is_some_and(|rest| rest.ends_with(".xml") && !rest.contains('/'))
        })
        .map(|name| part(path, &name))
        .find(|xml| xml.contains(needle))
        .unwrap_or_else(|| panic!("no chart part mentions {needle}"))
}

/// A rename used to update only the `<sheet>` entry, the modeled formulas
/// and the modeled charts: every retained reference kept the old name and
/// pointed at a sheet that no longer existed (`=SUM(Rev)` read #NAME?),
/// while the export still said "Lossless". Each one follows the rename now,
/// quoted where the new name needs it.
#[test]
fn renaming_a_sheet_rewrites_every_retained_reference() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("rename.xlsx");
    write_rename_fixture(&source);
    let model_id = import(dir.path(), &source);
    apply(&model_id, vec![rename("Data", "Data 2024")]);
    let output = dir.path().join("renamed.xlsx");
    let message = export(&model_id, &output);
    assert!(lossless(&message), "{message}");

    let workbook = part(&output, "xl/workbook.xml");
    for name in [
        "<definedName name=\"Rev\">'Data 2024'!$A$1:$A$2</definedName>",
        ">'Data 2024'!$A$2</definedName>",
        "<definedName name=\"UsesLocal\">'Data 2024'!Local*2</definedName>",
    ] {
        assert!(workbook.contains(name), "{name} in {workbook}");
    }
    let other = part(&output, "xl/worksheets/sheet2.xml");
    for reference in [
        "<formula>'Data 2024'!$A$1&gt;3</formula>",
        "<formula1>'Data 2024'!$A$1:$A$2</formula1>",
        "location=\"'Data 2024'!A1\"",
    ] {
        assert!(other.contains(reference), "{reference} in {other}");
    }
    let radar = chart_part_mentioning(&output, "radarChart");
    assert!(
        radar.contains("<c:f>'Data 2024'!$A$1:$A$2</c:f>"),
        "{radar}"
    );
    let pivot = part(&output, "xl/pivotCache/pivotCacheDefinition1.xml");
    assert!(pivot.contains("sheet=\"Data 2024\""), "{pivot}");
    for (label, xml) in [
        ("workbook", &workbook),
        ("Other", &other),
        ("radar", &radar),
    ] {
        assert!(
            !xml.contains(">Data!") && !xml.contains("\"Data!"),
            "{label}: {xml}"
        );
    }
    if let Some(names) = openpyxl(
        &output,
        "",
        "print(wb.defined_names['Rev'].attr_text, wb['Other'].data_validations.dataValidation[0].formula1)",
    ) {
        assert_eq!(names, "'Data 2024'!$A$1:$A$2 'Data 2024'!$A$1:$A$2");
    }
    let cells = reimported(dir.path(), &output);
    assert_eq!(
        cells["Other!A1"].1.as_deref(),
        Some("=SUM('Data 2024'!A1:A2)")
    );
    evict_session(&model_id);
}

/// Renames apply as one mapping by sheet identity: swapping two names
/// sends every retained reference to the sheet it always meant.
#[test]
fn swapped_sheet_names_send_retained_references_to_the_same_sheets() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("swap.xlsx");
    write_rename_fixture(&source);
    let model_id = import(dir.path(), &source);
    apply(
        &model_id,
        vec![
            rename("Data", "Swap"),
            rename("Other", "Data"),
            rename("Swap", "Other"),
        ],
    );
    let output = dir.path().join("swapped.xlsx");
    let message = export(&model_id, &output);
    assert!(lossless(&message), "{message}");
    let workbook = part(&output, "xl/workbook.xml");
    assert!(
        workbook.contains("<definedName name=\"Rev\">Other!$A$1:$A$2</definedName>"),
        "{workbook}"
    );
    // The original `Other` part, now named `Data`, still points at the
    // original `Data` sheet, now named `Other`.
    let rules = part(&output, "xl/worksheets/sheet2.xml");
    assert!(rules.contains("location=\"Other!A1\""), "{rules}");
    assert!(
        rules.contains("<formula1>Other!$A$1:$A$2</formula1>"),
        "{rules}"
    );
    let radar = chart_part_mentioning(&output, "radarChart");
    assert!(radar.contains("<c:f>Other!$A$1:$A$2</c:f>"), "{radar}");
    evict_session(&model_id);
}

// ── Sheet deletes ──────────────────────────────────────────────────

/// Deleting a sheet used to leave every retained reference to it, and the
/// model's own formulas, naming a sheet the file no longer has, while the
/// export said "Lossless". Each is written in Excel's form for a deleted
/// sheet now (`#REF!$A$1`); a name scoped to the sheet goes with it, as in
/// Excel; what has no such form (a pivot cache's source sheet) stays as
/// written and is named.
#[test]
fn deleting_a_sheet_writes_every_reference_to_it_as_excel_does() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("delete.xlsx");
    write_rename_fixture(&source);
    let model_id = import(dir.path(), &source);
    apply(
        &model_id,
        vec![SpreadsheetModelOperation::DeleteSheet {
            name: "Data".into(),
        }],
    );
    let output = dir.path().join("deleted.xlsx");
    let message = export(&model_id, &output);
    assert!(!lossless(&message), "{message}");
    assert!(
        message.contains(
            "References to deleted sheets now read #REF!, as Excel writes them, in 3 parts \
             (xl/charts/chart1.xml, xl/workbook.xml, xl/worksheets/sheet2.xml)."
        ),
        "{message}"
    );
    assert!(
        message.contains("xl/pivotCache/pivotCacheDefinition1.xml"),
        "the pivot source that stays is named: {message}"
    );

    let workbook = part(&output, "xl/workbook.xml");
    for name in [
        "<definedName name=\"Rev\">#REF!$A$1:$A$2</definedName>",
        "<definedName name=\"UsesLocal\">#REF!*2</definedName>",
    ] {
        assert!(workbook.contains(name), "{name} in {workbook}");
    }
    assert!(!workbook.contains("name=\"Local\""), "{workbook}");
    let other = part(&output, "xl/worksheets/sheet2.xml");
    for reference in [
        "<f>SUM(#REF!A1:A2)</f>",
        "<formula>#REF!$A$1&gt;3</formula>",
        "<formula1>#REF!$A$1:$A$2</formula1>",
        "location=\"#REF!A1\"",
    ] {
        assert!(other.contains(reference), "{reference} in {other}");
    }
    let radar = chart_part_mentioning(&output, "radarChart");
    assert!(radar.contains("<c:f>#REF!$A$1:$A$2</c:f>"), "{radar}");
    for (label, xml) in [
        ("workbook", &workbook),
        ("Other", &other),
        ("radar", &radar),
    ] {
        assert!(!xml.contains("Data!"), "{label}: {xml}");
    }
    let pivot = part(&output, "xl/pivotCache/pivotCacheDefinition1.xml");
    assert!(pivot.contains("sheet=\"Data\""), "{pivot}");
    if let Some(names) = openpyxl(
        &output,
        "",
        "print(wb.defined_names['Rev'].attr_text, wb['Other'].data_validations.dataValidation[0].formula1)",
    ) {
        assert_eq!(names, "#REF!$A$1:$A$2 #REF!$A$1:$A$2");
    }
    let cells = reimported(dir.path(), &output);
    assert_eq!(cells["Other!A1"].1.as_deref(), Some("=SUM(#REF!A1:A2)"));
    evict_session(&model_id);
}

/// The deleted-sheet rule follows the sheet, not the name it had at
/// import: a sheet renamed and then deleted, or added since import and then
/// deleted, breaks the model's formulas into it too. Its references used to
/// be written as they were, naming a sheet the file does not have, while
/// the export said "Lossless" or named the part as rewritten.
#[test]
fn a_sheet_renamed_or_added_and_then_deleted_reads_ref_errors() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("rename-delete.xlsx");
    write_rename_fixture(&source);
    let model_id = import(dir.path(), &source);
    apply(&model_id, vec![rename("Data", "Data 2")]);
    apply(
        &model_id,
        vec![SpreadsheetModelOperation::DeleteSheet {
            name: "Data 2".into(),
        }],
    );
    let output = dir.path().join("rename-deleted.xlsx");
    let message = export(&model_id, &output);
    assert!(!lossless(&message), "{message}");
    let workbook = part(&output, "xl/workbook.xml");
    assert!(
        workbook.contains("<definedName name=\"Rev\">#REF!$A$1:$A$2</definedName>"),
        "{workbook}"
    );
    let other = part(&output, "xl/worksheets/sheet2.xml");
    assert!(other.contains("<f>SUM(#REF!A1:A2)</f>"), "{other}");
    for (label, xml) in [("workbook", &workbook), ("Other", &other)] {
        assert!(
            !xml.contains("Data 2") && !xml.contains("Data!"),
            "{label}: {xml}"
        );
    }
    evict_session(&model_id);

    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("add-delete.xlsx");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet().set_name("Plain").unwrap();
    sheet.write_number(0, 0, 5.0).unwrap();
    workbook.save(&source).unwrap();
    let model_id = import(dir.path(), &source);
    apply(
        &model_id,
        vec![SpreadsheetModelOperation::AddSheet {
            name: "New".into(),
            index: None,
        }],
    );
    apply(
        &model_id,
        vec![
            set_cells("New", vec![text("A1", "3")]),
            set_cells("Plain", vec![formula("B1", "=New!A1*2")]),
        ],
    );
    apply(
        &model_id,
        vec![SpreadsheetModelOperation::DeleteSheet { name: "New".into() }],
    );
    assert_eq!(
        projected(&model_id)["Plain!B1"],
        ("#REF!".to_string(), Some("=New!A1*2".to_string())),
        "the model reads the reference as broken"
    );
    let output = dir.path().join("add-deleted.xlsx");
    let message = export(&model_id, &output);
    assert!(in_place_not_lossless(&message), "{message}");
    assert!(
        message.contains(
            "References to deleted sheets now read #REF!, as Excel writes them, in 1 part \
             (xl/worksheets/sheet1.xml)."
        ),
        "{message}"
    );
    let plain = part(&output, "xl/worksheets/sheet1.xml");
    assert!(
        cell_xml(&plain, "B1").contains("<f>#REF!A1*2</f>"),
        "{plain}"
    );
    evict_session(&model_id);
}

/// The rebuilt workbook used to write the model's formulas and names
/// into a deleted sheet as they were, naming a sheet the file does not
/// have, while saying the formulas were exported. It writes them as the
/// in-place export does now, and says how many.
#[test]
fn the_rebuild_writes_references_to_a_deleted_sheet_as_excel_does() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("rebuild-delete.xlsx");
    write_rename_fixture(&source);
    let model_id = import(dir.path(), &source);
    apply(
        &model_id,
        vec![SpreadsheetModelOperation::DeleteSheet {
            name: "Data".into(),
        }],
    );
    let package = crate::storage::spreadsheet_model::model_recorded_source_package(&model_id)
        .unwrap()
        .unwrap();
    let aside = dir.path().join("package-aside");
    std::fs::rename(&package, &aside).unwrap();
    let rebuilt = dir.path().join("rebuilt-deleted.xlsx");
    assert_eq!(
        export_model_xlsx(&model_id, None, &rebuilt, true).unwrap_err(),
        crate::spreadsheet::date_system::DateSystemError::Unverified.to_string(),
        "a missing retained source must not bypass date-system admission"
    );
    assert!(!rebuilt.exists());
    std::fs::rename(&aside, &package).unwrap();
    // Exercise the rebuild writer with provenance intact. Removing the
    // source is no longer a legitimate way to force the public fallback.
    let message = super::write_model_xlsx_rebuilt(
        &rebuilt,
        &model_id,
        None,
        &SpreadsheetOperationContext::default(),
    )
    .unwrap()
    .note();
    assert_strict_package(&rebuilt);
    keep_for_outside_checkers(&rebuilt);
    assert!(
        message.contains(
            "References to deleted sheets now read #REF!, as Excel writes them, in 1 cell \
             (Other!A1) and 1 defined name (UsesLocal)."
        ),
        "{message}"
    );
    let other = part(&rebuilt, "xl/worksheets/sheet1.xml");
    assert!(other.contains("<f>SUM(#REF!A1:A2)</f>"), "{other}");
    let workbook = part(&rebuilt, "xl/workbook.xml");
    for name in [
        "<definedName name=\"Rev\">#REF!$A$1:$A$2</definedName>",
        "<definedName name=\"UsesLocal\">#REF!*2</definedName>",
    ] {
        assert!(workbook.contains(name), "{name} in {workbook}");
    }
    assert!(!workbook.contains("Data!"), "{workbook}");
    evict_session(&model_id);
}

/// A deleted sheet's own charts stay behind as parts no sheet shows. The
/// export used to rewrite them to #REF! and tell the user so; it leaves
/// them as they were and says nothing about them.
#[test]
fn a_deleted_sheets_own_charts_are_not_reported_as_rewritten() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("own-charts.xlsx");
    let mut workbook = Workbook::new();
    let data = workbook.add_worksheet().set_name("Data").unwrap();
    data.write_number(0, 0, 1.0).unwrap();
    data.write_number(1, 0, 5.0).unwrap();
    for (row, kind) in [(4, ChartType::Radar), (20, ChartType::Column)] {
        let mut chart = Chart::new(kind);
        chart.add_series().set_values(("Data", 0, 0, 1, 0));
        data.insert_chart(row, 4, &chart).unwrap();
    }
    let other = workbook.add_worksheet().set_name("Other").unwrap();
    other.write_number(0, 0, 3.0).unwrap();
    workbook.save(&source).unwrap();
    let model_id = import(dir.path(), &source);
    apply(
        &model_id,
        vec![SpreadsheetModelOperation::DeleteSheet {
            name: "Data".into(),
        }],
    );
    let output = dir.path().join("own-charts-out.xlsx");
    let message = export(&model_id, &output);
    assert!(!message.contains("xl/charts/"), "{message}");
    assert!(!message.contains("#REF!"), "{message}");
    for chart in ["xl/charts/chart1.xml", "xl/charts/chart2.xml"] {
        assert_eq!(part(&output, chart), part(&source, chart), "{chart}");
    }
    evict_session(&model_id);
}

/// A sheet deleted and then added again under its name: Excel and the
/// model's names break every reference written before the delete, so the
/// retained ones read #REF!. A model formula naming the sheet can mean the
/// deleted sheet (the model shows #REF!) or the new one, so it is written
/// as it is and named, never called lossless.
#[test]
fn a_sheet_added_back_under_a_deleted_name_breaks_the_old_references() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("re-add.xlsx");
    write_rename_fixture(&source);
    let model_id = import(dir.path(), &source);
    apply(
        &model_id,
        vec![
            SpreadsheetModelOperation::DeleteSheet {
                name: "Data".into(),
            },
            SpreadsheetModelOperation::AddSheet {
                name: "data".into(),
                index: None,
            },
        ],
    );
    apply(
        &model_id,
        vec![
            set_cells("data", vec![text("A1", "7")]),
            set_cells("Other", vec![formula("C1", "=data!A1")]),
        ],
    );
    let cells = projected(&model_id);
    assert_eq!(
        cells["Other!A1"].0, "#REF!",
        "the model reads the old one as broken"
    );
    assert_eq!(cells["Other!C1"].0, "7", "and the new one as the new sheet");
    let output = dir.path().join("re-added.xlsx");
    let receipt = crate::spreadsheet::export::export_model_artifact(
        &output,
        crate::spreadsheet::export::ModelExportRequest {
            model_id: &model_id,
            snapshot_id: None,
            sheet_name: None,
            format: "xlsx",
            confirm_rebuild: false,
        },
        crate::storage::artifact_versions::ArtifactPublication::Replace,
        &SpreadsheetOperationContext::default(),
        |_| Ok(()),
    )
    .unwrap();
    assert_strict_package(&output);
    keep_for_outside_checkers(&output);
    let message = receipt.message;
    assert!(!lossless(&message), "{message}");
    let workbook = part(&output, "xl/workbook.xml");
    assert!(
        workbook.contains("<definedName name=\"Rev\">#REF!$A$1:$A$2</definedName>"),
        "{workbook}"
    );
    let other = part(&output, "xl/worksheets/sheet2.xml");
    for reference in [
        "<f>SUM(Data!A1:A2)</f>",
        "<f>data!A1</f>",
        "<formula>#REF!$A$1&gt;3</formula>",
    ] {
        assert!(other.contains(reference), "{reference} in {other}");
    }
    let reused: Vec<&str> = receipt
        .kept_anchors
        .iter()
        .filter(|kept| kept.anchor == crate::spreadsheet::KeptAnchor::ReusedSheetName)
        .map(|kept| kept.subject.as_str())
        .collect();
    assert_eq!(
        reused,
        ["Other!A1 (=SUM(Data!A1:A2))", "Other!C1 (=data!A1)"],
        "{message}"
    );
    assert!(
        message.contains("a formula naming a deleted sheet whose name a later sheet holds"),
        "{message}"
    );
    evict_session(&model_id);
}

// ── Notes ──────────────────────────────────────────────────────────

/// `add_comment` is documented, returns ok, and the rebuilt workbook writes
/// it, but the in-place export (every retained .xlsx) silently dropped the
/// note while saying "Lossless". It is written as an Excel note now: into a
/// new comments part and VML drawing, or beside the sheet's own notes.
#[test]
fn added_notes_are_written_by_the_in_place_export() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("notes.xlsx");
    let mut workbook = Workbook::new();
    let bare = workbook.add_worksheet().set_name("Bare").unwrap();
    bare.write_string(0, 0, "x").unwrap();
    let noted = workbook.add_worksheet().set_name("Noted").unwrap();
    noted.write_string(0, 0, "y").unwrap();
    noted
        .insert_note(0, 0, &Note::new("original A1").set_author("Ann"))
        .unwrap();
    noted
        .insert_note(1, 0, &Note::new("original A2").set_author("Ann"))
        .unwrap();
    workbook.save(&source).unwrap();
    let model_id = import(dir.path(), &source);
    apply(
        &model_id,
        vec![
            add_comment("Bare", "F1", "New & <note>"),
            add_comment("Bare", "F1", "second thought"),
            add_comment("Noted", "C3", "beside the originals"),
        ],
    );
    let output = dir.path().join("noted.xlsx");
    let message = export(&model_id, &output);
    assert!(lossless(&message), "{message}");
    let script = "for name in ('Bare', 'Noted'):\n    ws = wb[name]\n    \
                  print(sorted((c.coordinate, c.comment.text) for row in ws.iter_rows() for c in row if c.comment))";
    if let (Some(before), Some(notes)) =
        (openpyxl(&source, "", script), openpyxl(&output, "", script))
    {
        // The sheet's own notes read as they did; the added ones beside them.
        let originals = before.lines().nth(1).unwrap().trim_end_matches(']');
        assert_eq!(
            notes,
            format!(
                "[('F1', 'Jon:\\nNew & <note>\\n\\nJon:\\nsecond thought')]\n\
                 {originals}, ('C3', 'beside the originals')]"
            )
        );
    }
    // The sheet's own notes keep their bytes; the new one is appended.
    let comments = |path: &Path| {
        part_names(path)
            .into_iter()
            .filter(|name| name.contains("comments"))
            .map(|name| part(path, &name))
            .collect::<Vec<_>>()
    };
    let original_notes = comments(&source).remove(0);
    let original_list = &original_notes
        [original_notes.find("<comment ").unwrap()..original_notes.find("</commentList>").unwrap()];
    assert!(
        comments(&output)
            .iter()
            .any(|xml| xml.contains(original_list) && xml.contains("ref=\"C3\"")),
        "{:?}",
        comments(&output)
    );

    // Re-imported, the notes are the file's own and survive the next export.
    let again = import(&dir.path().join("again"), &output);
    apply(&again, vec![set_cells("Bare", vec![text("A2", "edit")])]);
    let second = dir.path().join("noted-again.xlsx");
    let message = export(&again, &second);
    assert!(lossless(&message), "{message}");
    if let Some(notes) = openpyxl(&second, "", script) {
        assert!(notes.contains("('F1', 'Jon:\\nNew & <note>"), "{notes}");
    }
    evict_session(&again);
    evict_session(&model_id);
}

/// A cell holds one note. A note added where the original workbook already
/// has one cannot be written beside it, so the export says so instead of
/// claiming to be lossless.
#[test]
fn a_note_on_a_cell_that_already_has_one_is_named_not_dropped_silently() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("collide.xlsx");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet().set_name("Noted").unwrap();
    sheet.write_string(0, 0, "y").unwrap();
    sheet
        .insert_note(0, 0, &Note::new("original").set_author("Ann"))
        .unwrap();
    workbook.save(&source).unwrap();
    let model_id = import(dir.path(), &source);
    apply(&model_id, vec![add_comment("Noted", "A1", "mine")]);
    let output = dir.path().join("collide-out.xlsx");
    let message = export(&model_id, &output);
    assert!(!lossless(&message), "{message}");
    assert!(message.contains("Noted!A1"), "{message}");
    evict_session(&model_id);
}

/// `add_comment` took any text as its cell. A range (`D4:E5`) or a
/// qualified address (`Plain!F6`) returned ok, and the in-place export then
/// dropped the note while saying "Lossless"; `$G$7` was written as a `ref`
/// that is no cell reference and slipped past the one-note-per-cell check.
/// A note names one cell inside Excel's grid, stored and written as `G7`.
#[test]
fn a_note_names_one_cell_and_is_written_under_its_canonical_reference() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("addresses.xlsx");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet().set_name("Plain").unwrap();
    sheet.write_string(0, 0, "y").unwrap();
    sheet
        .insert_note(0, 0, &Note::new("original").set_author("Ann"))
        .unwrap();
    workbook.save(&source).unwrap();
    let model_id = import(dir.path(), &source);
    for cell in ["D4:E5", "Plain!F6", "XFE1", "A1048577", "", "7G"] {
        let refused = apply_operations(&model_id, "user", vec![add_comment("Plain", cell, "x")]);
        assert!(refused.is_err(), "add_comment accepted {cell:?}");
    }
    apply(
        &model_id,
        vec![
            add_comment("Plain", "$G$7", "absolute"),
            add_comment("Plain", "$a$1", "mine"),
        ],
    );
    let stored = query_model(&model_id, "SELECT cell_ref FROM comments ORDER BY 1", 10).unwrap();
    assert_eq!(stored.rows, [[json!("A1")], [json!("G7")]]);
    let output = dir.path().join("addresses-out.xlsx");
    let message = export(&model_id, &output);
    assert!(!lossless(&message), "{message}");
    assert!(message.contains("Plain!A1"), "{message}");
    let notes = part(&output, "xl/comments1.xml");
    assert!(notes.contains("<comment ref=\"G7\""), "{notes}");
    assert!(!notes.contains('$'), "{notes}");
    let script = "ws = wb['Plain']\n\
                  print(sorted((c.coordinate, c.comment.text) for row in ws.iter_rows() for c in row if c.comment))";
    if let Some(notes) = openpyxl(&output, "", script) {
        // rust_xlsxwriter writes the author into the original note's text.
        assert_eq!(notes, "[('A1', 'Ann:\\noriginal'), ('G7', 'absolute')]");
    }
    evict_session(&model_id);
}

/// Each note of a comments part as (cell, author, text), sorted: the text
/// is every `<t>` run of the comment, joined.
fn notes_in_comments_part(xml: &str) -> Vec<(String, String, String)> {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(xml);
    let (mut authors, mut notes) = (Vec::new(), Vec::new());
    let (mut in_author, mut in_text) = (false, false);
    let mut current: Option<(String, usize, String)> = None;
    loop {
        match reader.read_event().unwrap() {
            Event::Start(element) => match element.local_name().as_ref() {
                b"author" => {
                    in_author = true;
                    authors.push(String::new());
                }
                b"comment" => {
                    let attribute = |name: &[u8]| {
                        let value = element.try_get_attribute(name).unwrap().unwrap();
                        crate::ooxml::unescaped_value(&value, reader.decoder()).unwrap()
                    };
                    let author = attribute(b"authorId").parse().unwrap();
                    current = Some((attribute(b"ref"), author, String::new()));
                }
                b"t" => in_text = true,
                _ => {}
            },
            Event::End(element) => match element.local_name().as_ref() {
                b"author" => in_author = false,
                b"t" => in_text = false,
                b"comment" => {
                    let (cell, author, text) = current.take().unwrap();
                    notes.push((cell, authors[author].clone(), text));
                }
                _ => {}
            },
            event @ (Event::Text(_) | Event::GeneralRef(_)) => {
                let text = crate::ooxml::event_text(&event).unwrap();
                if in_author {
                    authors.last_mut().unwrap().push_str(&text);
                } else if let (true, Some((_, _, note))) = (in_text, current.as_mut()) {
                    note.push_str(&text);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    notes.sort();
    notes
}

/// The in-place export and the rebuild merge a cell's comments by one rule
/// in one order (`merge_note_comments`, created_at then rowid), so a
/// model's notes read the same whichever writer runs.
#[test]
fn both_writers_write_a_cells_comments_as_the_same_note() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("writers.xlsx");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet().set_name("Plain").unwrap();
    sheet.write_string(0, 0, "y").unwrap();
    workbook.save(&source).unwrap();
    let model_id = import(dir.path(), &source);
    let comment = |cell: &str, author: &str, body: &str| SpreadsheetModelOperation::AddComment {
        sheet: "Plain".into(),
        cell: cell.into(),
        body: body.into(),
        author: Some(author.into()),
    };
    // One batch shares a created_at: rowid orders it.
    apply(
        &model_id,
        vec![
            comment("C3", "Zed", "first"),
            comment("C3", "Ann", "second"),
            // rust_xlsxwriter 0.83 names a note's author by sorted position,
            // not by id (fixed upstream by 0.100), so the rebuild mislabels
            // an author that sorts before one met earlier. These sort in
            // the order the rebuild meets them.
            comment("B2", "Ben", "alone"),
        ],
    );
    apply(&model_id, vec![comment("C3", "Jon", "third")]);
    let notes_of = |path: &Path| {
        let mut archive = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
        let name = crate::ooxml::zip_names(&mut archive)
            .unwrap()
            .into_iter()
            .find(|name| name.starts_with("xl/comments"))
            .unwrap();
        let xml = crate::ooxml::zip_text(&mut archive, &name).unwrap();
        notes_in_comments_part(&xml)
    };
    let in_place = dir.path().join("in-place.xlsx");
    assert!(lossless(&export(&model_id, &in_place)));

    let rebuilt = dir.path().join("rebuilt.xlsx");
    super::rebuild_verified_model_for_test(&model_id, &rebuilt);
    assert_strict_package(&rebuilt);

    let expected = [
        ("B2".to_string(), "Ben".to_string(), "alone".to_string()),
        (
            "C3".to_string(),
            "GlassWork".to_string(),
            "Zed:\nfirst\n\nAnn:\nsecond\n\nJon:\nthird".to_string(),
        ),
    ];
    assert_eq!(notes_of(&in_place), expected);
    // The rebuild also writes Excel's bold author line before the text.
    let prefixed: Vec<_> = expected
        .iter()
        .map(|(cell, author, text)| (cell.clone(), author.clone(), format!("{author}:\n{text}")))
        .collect();
    assert_eq!(notes_of(&rebuilt), prefixed);
    evict_session(&model_id);
}

fn attach_source(sheet: &str, cell: &str, title: &str) -> SpreadsheetModelOperation {
    SpreadsheetModelOperation::AttachSource {
        sheet: sheet.into(),
        cell: cell.into(),
        title: title.into(),
        uri: Some("https://example.com/filing?a=1&b=2".into()),
        source_type: None,
        anchor: None,
        excerpt: Some("Reported input".into()),
    }
}

/// The notes of an export's first comments part, as `notes_in_comments_part`.
fn exported_notes(path: &Path) -> Vec<(String, String, String)> {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    let name = crate::ooxml::zip_names(&mut archive)
        .unwrap()
        .into_iter()
        .find(|name| name.starts_with("xl/comments"))
        .unwrap_or_else(|| panic!("{} has no comments part", path.display()));
    let xml = crate::ooxml::zip_text(&mut archive, &name).unwrap();
    notes_in_comments_part(&xml)
}

/// `attach_source` binds a citation to a cell and the rebuilt workbook
/// writes it as an Excel note, but the in-place export (every retained
/// .xlsx) wrote nothing for it while saying "Lossless". Both writers write
/// it now, merged with the cell's comments by the same rule.
#[test]
fn both_writers_write_an_attached_source_as_the_same_note() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("cited.xlsx");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet().set_name("Plain").unwrap();
    sheet.write_string(0, 0, "y").unwrap();
    sheet.write_number(0, 1, 5.0).unwrap();
    sheet.write_number(0, 2, 7.0).unwrap();
    workbook.save(&source).unwrap();
    let model_id = import(dir.path(), &source);
    apply(&model_id, vec![add_comment("Plain", "C1", "check this")]);
    apply(
        &model_id,
        vec![
            attach_source("Plain", "B1", "Annual filing"),
            attach_source("Plain", "C1", "Quarterly filing"),
        ],
    );
    let in_place = dir.path().join("cited-in-place.xlsx");
    let message = export(&model_id, &in_place);
    assert!(lossless(&message), "{message}");

    let rebuilt = dir.path().join("cited-rebuilt.xlsx");
    super::rebuild_verified_model_for_test(&model_id, &rebuilt);
    assert_strict_package(&rebuilt);

    let citation = |title: &str| {
        format!("Source: {title}\nhttps://example.com/filing?a=1&b=2\nReported input")
    };
    let expected = [
        (
            "B1".to_string(),
            "GlassWork".to_string(),
            citation("Annual filing"),
        ),
        (
            "C1".to_string(),
            "GlassWork".to_string(),
            format!(
                "Jon:\ncheck this\n\nGlassWork:\n{}",
                citation("Quarterly filing")
            ),
        ),
    ];
    assert_eq!(exported_notes(&in_place), expected);
    // The rebuild also writes Excel's bold author line before the text.
    let prefixed: Vec<_> = expected
        .iter()
        .map(|(cell, author, text)| (cell.clone(), author.clone(), format!("{author}:\n{text}")))
        .collect();
    assert_eq!(exported_notes(&rebuilt), prefixed);

    // Re-imported, the citation notes are the file's own and survive the
    // next export without being reported as notes it could not write.
    let again = import(&dir.path().join("again"), &in_place);
    apply(&again, vec![set_cells("Plain", vec![text("A2", "edit")])]);
    let second = dir.path().join("cited-again.xlsx");
    let message = export(&again, &second);
    assert!(lossless(&message), "{message}");
    assert_eq!(exported_notes(&second), expected);
    evict_session(&again);
    evict_session(&model_id);
}

/// A citation on a cell that already has a note in the original workbook
/// cannot be written beside it; the export names it as a source citation.
#[test]
fn an_unwritten_source_citation_is_named_as_one() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("cited-collide.xlsx");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet().set_name("Noted").unwrap();
    sheet.write_number(0, 0, 5.0).unwrap();
    sheet
        .insert_note(0, 0, &Note::new("original").set_author("Ann"))
        .unwrap();
    workbook.save(&source).unwrap();
    let model_id = import(dir.path(), &source);
    apply(
        &model_id,
        vec![attach_source("Noted", "A1", "Annual filing")],
    );
    let output = dir.path().join("cited-collide-out.xlsx");
    let message = export(&model_id, &output);
    assert!(in_place_not_lossless(&message), "{message}");
    assert!(
        message.contains(
            "Did not write 1 added note(s), 1 of them a source citation: Noted!A1 (the cell \
             already has a note in the original workbook)."
        ),
        "{message}"
    );
    evict_session(&model_id);
}

// ── Imported charts ────────────────────────────────────────────────

#[test]
fn an_imported_chart_refreshes_only_the_edited_numeric_point() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("line.xlsx");
    let mut workbook = Workbook::new();
    let data = workbook.add_worksheet().set_name("R&D's sales").unwrap();
    let mut chart = Chart::new(ChartType::Line);
    for col in 0..3 {
        for row in 0..5 {
            data.write_number(row, col, (row + 1) * (u32::from(col) + 1))
                .unwrap();
        }
        chart
            .add_series()
            .set_values(("R&D's sales", 0, col, 4, col));
    }
    chart.title().set_name("Quarterly sales");
    data.insert_chart(0, 4, &chart).unwrap();
    workbook.save(&source).unwrap();
    let original = chart_part_mentioning(&source, "lineChart");
    let point = r#"<c:pt idx="1"><c:v>4</c:v>"#;
    assert_eq!(original.matches(point).count(), 1, "{original}");
    let model_id = import(dir.path(), &source);
    let mut edit = text("B2", "");
    edit.value = Some(json!(40));
    apply(&model_id, vec![set_cells("R&D's sales", vec![edit])]);
    let output = dir.path().join("updated-line.xlsx");
    let message = export(&model_id, &output);
    assert!(lossless(&message), "{message}");
    let saved = chart_part_mentioning(&output, "lineChart");
    assert_eq!(
        saved,
        original.replace(point, &point.replace(">4<", ">40<"))
    );
    evict_session(&model_id);
}

/// A column chart styled the way a user styles one: a red series, a gap
/// width, and a title whose trailing space is preserved.
fn write_styled_chart_fixture(path: &Path) {
    let mut workbook = Workbook::new();
    let data = workbook.add_worksheet().set_name("Data").unwrap();
    for (row, (label, value)) in [("Q1", 10.0), ("Q2", 20.0), ("Q3", 30.0)]
        .iter()
        .enumerate()
    {
        data.write_string(row as u32 + 1, 1, *label).unwrap();
        data.write_number(row as u32 + 1, 0, *value).unwrap();
    }
    let mut chart = Chart::new(ChartType::Column);
    chart
        .add_series()
        .set_categories(("Data", 1, 1, 3, 1))
        .set_values(("Data", 1, 0, 3, 0))
        .set_gap(40)
        .set_format(ChartFormat::new().set_solid_fill(ChartSolidFill::new().set_color("#C00000")));
    chart.title().set_name("Revenue ");
    data.insert_chart(1, 4, &chart).unwrap();
    workbook.save(path).unwrap();
}

/// What a chart's styling is, as written: its part minus the `<c:f>`
/// reference texts and data caches a range move may change.
fn chart_styling(xml: &str) -> String {
    let mut out = String::new();
    let mut rest = xml;
    while let Some(start) = rest.find("<c:f>") {
        out.push_str(&rest[..start]);
        rest = &rest[start + rest[start..].find("</c:f>").unwrap() + "</c:f>".len()..];
    }
    out.push_str(rest);
    out
}

/// Inserting a row (or renaming the sheet) rewrites an imported chart's
/// references in the model, and that used to replace the whole retained
/// chart with GlassWork's default rendering: series colour, gap width and
/// title styling lost, still called lossless. Only the references move now;
/// a real chart edit still redraws it, and the export says so.
#[test]
fn an_imported_chart_keeps_its_styling_when_only_its_ranges_move() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("styled-chart.xlsx");
    write_styled_chart_fixture(&source);
    let original = chart_part_mentioning(&source, "barChart");
    assert!(original.contains("<c:gapWidth val=\"40\"/>"), "{original}");
    assert!(original.contains("C00000"), "{original}");
    let model_id = import(dir.path(), &source);
    let charts = list_model_charts(&model_id).unwrap();
    assert_eq!(charts.len(), 1, "the column chart is modeled");

    apply(&model_id, vec![insert_rows("Data", 1, 1)]);
    let shifted = dir.path().join("chart-shifted.xlsx");
    let message = export(&model_id, &shifted);
    assert!(lossless(&message), "{message}");
    let chart = chart_part_mentioning(&shifted, "barChart");
    assert_eq!(chart_styling(&chart), chart_styling(&original));
    assert!(chart.contains("<c:f>Data!$A$3:$A$5</c:f>"), "{chart}");
    assert!(chart.contains("<c:f>Data!$B$3:$B$5</c:f>"), "{chart}");

    apply(&model_id, vec![rename("Data", "Data 2024")]);
    let renamed = dir.path().join("chart-renamed.xlsx");
    let message = export(&model_id, &renamed);
    assert!(lossless(&message), "{message}");
    let chart = chart_part_mentioning(&renamed, "barChart");
    assert_eq!(chart_styling(&chart), chart_styling(&original));
    assert!(
        chart.contains("<c:f>'Data 2024'!$A$3:$A$5</c:f>"),
        "{chart}"
    );

    let mut spec = list_model_charts(&model_id).unwrap()[0].spec.clone();
    spec.title = Some("Retitled".into());
    apply(
        &model_id,
        vec![SpreadsheetModelOperation::UpdateChart {
            chart_id: charts[0].id.clone(),
            sheet_name: None,
            anchor_cell: None,
            width: None,
            height: None,
            spec: Some(spec),
        }],
    );
    let edited = dir.path().join("chart-edited.xlsx");
    let message = export(&model_id, &edited);
    assert!(!lossless(&message), "{message}");
    assert!(message.contains("Redrew 1 imported chart"), "{message}");
    assert!(chart_part_mentioning(&edited, "barChart").contains("Retitled"));
    evict_session(&model_id);
}

// ── Structural deletes ─────────────────────────────────────────────

/// Sheets `Rows` (1, 2, 4, 8, 16, 32 down A1:A6) and `Cols` (the same
/// across A1:F1), a same-sheet total on each, cross-sheet references from
/// `Calc`, and the name `Total` over `Rows!$A$1:$A$3`.
fn write_shrink_fixture(path: &Path) {
    let values = [1.0, 2.0, 4.0, 8.0, 16.0, 32.0];
    let mut workbook = Workbook::new();
    let rows = workbook.add_worksheet().set_name("Rows").unwrap();
    for (index, value) in values.iter().enumerate() {
        rows.write_number(index as u32, 0, *value).unwrap();
    }
    rows.write_formula(9, 2, "=SUM(A1:A3)").unwrap();
    let cols = workbook.add_worksheet().set_name("Cols").unwrap();
    for (index, value) in values.iter().enumerate() {
        cols.write_number(0, index as u16, *value).unwrap();
    }
    cols.write_formula(9, 0, "=SUM(A1:C1)").unwrap();
    let calc = workbook.add_worksheet().set_name("Calc").unwrap();
    for (row, formula) in SHRINK_CASES.iter().map(|case| case.0).enumerate() {
        calc.write_formula(row as u32, 0, formula).unwrap();
    }
    workbook.define_name("Total", "=Rows!$A$1:$A$3").unwrap();
    workbook.save(path).unwrap();
}

/// `Calc!A1:A11` before and after deleting `Rows` row 3 (the 4) and
/// `Cols` column C (the 4), with the value Excel and LibreOffice give.
const SHRINK_CASES: [(&str, &str, &str); 11] = [
    ("=SUM(Rows!A1:A3)", "=SUM(Rows!A1:A2)", "3"),
    ("=SUM(Rows!A3:A5)", "=SUM(Rows!A3:A4)", "24"),
    ("=SUM(Rows!$A$2:$A$4)", "=SUM(Rows!$A$2:$A$3)", "10"),
    ("=Rows!A3", "=#REF!", "#REF!"),
    ("=SUM(Rows!A3:A3)", "=SUM(#REF!)", "#REF!"),
    ("=Rows!A6", "=Rows!A5", "32"),
    ("=SUM(Cols!A1:C1)", "=SUM(Cols!A1:B1)", "3"),
    ("=SUM(Cols!C1:E1)", "=SUM(Cols!C1:D1)", "24"),
    ("=SUM(Cols!$B$1:$D$1)", "=SUM(Cols!$B$1:$C$1)", "10"),
    ("=Cols!C1", "=#REF!", "#REF!"),
    ("=SUM(Total)", "=SUM(Total)", "3"),
];

/// Cells as the app shows them once the engine recalculated the model.
fn recalculated(model_id: &str) -> BTreeMap<String, (String, Option<String>)> {
    crate::spreadsheet::warm_session(model_id).unwrap();
    projected(model_id)
}

/// Deleting a range's first, last or middle row or column used to break
/// the range (`SUM(A1:A3)` less row 3 read `SUM(A1:#REF!)`, so #VALUE!).
/// Ranges shrink as in Excel now, a range deleted whole is #REF!, and the
/// export and its re-import read the same formulas and values.
#[test]
fn deleting_rows_and_columns_shrinks_ranges_through_export_and_reimport() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("shrink.xlsx");
    write_shrink_fixture(&source);
    let model_id = import(dir.path(), &source);
    apply(
        &model_id,
        vec![
            SpreadsheetModelOperation::DeleteRows {
                sheet_name: "Rows".into(),
                row: 3,
                count: 1,
            },
            SpreadsheetModelOperation::DeleteCols {
                sheet_name: "Cols".into(),
                col: 3,
                count: 1,
            },
        ],
    );
    let check = |cells: &BTreeMap<String, (String, Option<String>)>, label: &str| {
        for (row, (_, formula, value)) in SHRINK_CASES.iter().enumerate() {
            let (shown, written) = &cells[&format!("Calc!A{}", row + 1)];
            assert_eq!(
                written.as_deref(),
                Some(*formula),
                "{label} Calc!A{}",
                row + 1
            );
            assert_eq!(shown, value, "{label} Calc!A{}", row + 1);
        }
        for (cell, formula) in [("Rows!C9", "=SUM(A1:A2)"), ("Cols!A10", "=SUM(A1:B1)")] {
            assert_eq!(
                cells[cell],
                ("3".into(), Some(formula.into())),
                "{label} {cell}"
            );
        }
    };
    let model = recalculated(&model_id);
    check(&model, "model");
    let names = query_model(&model_id, "SELECT name, range_ref FROM named_ranges", 10).unwrap();
    assert_eq!(
        names.rows,
        vec![vec![json!("Total"), json!("Rows!$A$1:$A$2")]]
    );

    let output = dir.path().join("shrunk.xlsx");
    let message = export(&model_id, &output);
    assert!(part(&output, "xl/workbook.xml")
        .contains(r#"<definedName name="Total">Rows!$A$1:$A$2</definedName>"#));
    assert!(
        !message.contains("a defined name, print area, or print titles on 'Rows' (Total)"),
        "{message}"
    );
    let calc = part(&output, "xl/worksheets/sheet3.xml");
    for (row, (_, formula, _)) in SHRINK_CASES.iter().enumerate() {
        let cell = cell_xml(&calc, &format!("A{}", row + 1)).to_string();
        let text = formula.trim_start_matches('=');
        assert!(cell.contains(&format!("<f>{text}</f>")), "{cell}");
    }

    let reimport_dir = dir.path().join("reimport");
    let reimported_id = import(&reimport_dir, &output);
    let reimported = recalculated(&reimported_id);
    evict_session(&reimported_id);
    assert_eq!(reimported, model, "the re-import recalculates to the model");
    evict_session(&model_id);
}

fn add_chart(sheet: &str, anchor: &str, values: &str) -> SpreadsheetModelOperation {
    SpreadsheetModelOperation::AddChart {
        sheet_name: sheet.into(),
        anchor_cell: anchor.into(),
        width: None,
        height: None,
        spec: serde_json::from_value(json!({"kind": "column", "series": [{"values": values}]}))
            .unwrap(),
        chart_id: None,
    }
}

/// A chart whose range names a sheet the export does not hold cannot be
/// written, and the export used to leave it out with only a log line while
/// saying "Lossless ... byte-for-byte". It names the chart now: one the
/// model added is not in the file, and an edit to an imported one is not,
/// so that chart stays as imported.
#[test]
fn a_chart_the_export_cannot_write_is_named_not_dropped_silently() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("chart-added.xlsx");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet().set_name("Plain").unwrap();
    sheet.write_number(0, 0, 5.0).unwrap();
    workbook.save(&source).unwrap();
    let model_id = import(dir.path(), &source);
    apply(
        &model_id,
        vec![SpreadsheetModelOperation::AddSheet {
            name: "New".into(),
            index: None,
        }],
    );
    apply(
        &model_id,
        vec![
            set_cells("New", vec![text("A1", "1"), text("A2", "2")]),
            add_chart("Plain", "D2", "New!$A$1:$A$2"),
        ],
    );
    apply(
        &model_id,
        vec![SpreadsheetModelOperation::DeleteSheet { name: "New".into() }],
    );
    assert_eq!(list_model_charts(&model_id).unwrap().len(), 1);
    let output = dir.path().join("chart-added-out.xlsx");
    let message = export(&model_id, &output);
    assert!(in_place_not_lossless(&message), "{message}");
    assert!(
        message.contains(
            "Did not write 1 chart the model holds: the chart at Plain!D2 (Chart range \
             'New!$A$1:$A$2' references sheet 'New', which is not in the workbook)."
        ),
        "{message}"
    );
    assert!(!part_names(&output)
        .iter()
        .any(|name| name.starts_with("xl/charts/")));
    evict_session(&model_id);

    // An imported chart on Other plots Data; an added one plots it too.
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("chart-imported.xlsx");
    let mut workbook = Workbook::new();
    let data = workbook.add_worksheet().set_name("Data").unwrap();
    for row in 0..3 {
        data.write_number(row, 0, f64::from(row + 1)).unwrap();
    }
    let other = workbook.add_worksheet().set_name("Other").unwrap();
    let mut chart = Chart::new(ChartType::Column);
    chart.add_series().set_values(("Data", 0, 0, 2, 0));
    other.insert_chart(4, 4, &chart).unwrap();
    workbook.save(&source).unwrap();
    let model_id = import(dir.path(), &source);
    let imported = list_model_charts(&model_id).unwrap();
    assert_eq!(imported.len(), 1, "the column chart is modeled");
    apply(&model_id, vec![add_chart("Other", "M2", "Data!$A$1:$A$3")]);
    apply(
        &model_id,
        vec![SpreadsheetModelOperation::DeleteSheet {
            name: "Data".into(),
        }],
    );
    let mut spec = imported[0].spec.clone();
    spec.title = Some("Retitled".into());
    apply(
        &model_id,
        vec![SpreadsheetModelOperation::UpdateChart {
            chart_id: imported[0].id.clone(),
            sheet_name: None,
            anchor_cell: None,
            width: None,
            height: None,
            spec: Some(spec),
        }],
    );
    let output = dir.path().join("chart-imported-out.xlsx");
    let message = export(&model_id, &output);
    assert!(!lossless(&message), "{message}");
    assert!(
        message.contains(
            "Did not write 2 charts the model holds: the edit to the imported chart at \
             Other!E5, which stays as imported (Chart range 'Data!$A$1:$A$3' references sheet \
             'Data', which is not in the workbook); the chart at Other!M2 (Chart range \
             'Data!$A$1:$A$3' references sheet 'Data', which is not in the workbook)."
        ),
        "{message}"
    );
    let charts: Vec<String> = part_names(&output)
        .into_iter()
        .filter(|name| name.starts_with("xl/charts/chart"))
        .collect();
    assert_eq!(charts, ["xl/charts/chart1.xml"], "only the imported chart");
    assert!(!part(&output, "xl/charts/chart1.xml").contains("Retitled"));
    evict_session(&model_id);
}

fn part_bytes(path: &Path, name: &str) -> Vec<u8> {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    let mut bytes = Vec::new();
    archive
        .by_name(name)
        .unwrap_or_else(|error| panic!("{name}: {error}"))
        .read_to_end(&mut bytes)
        .unwrap();
    bytes
}

/// `sheet name -> visibility` as the model holds it.
fn sheet_visibility(model_id: &str) -> BTreeMap<String, String> {
    query_model(model_id, "SELECT name, visibility FROM sheets", 100)
        .unwrap()
        .rows
        .into_iter()
        .map(|row| {
            (
                row[0].as_str().unwrap().to_string(),
                row[1].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

const MACRO_PROJECT: &[u8] = b"synthetic vbaProject \x00\x01\x02\xff not text";
const THREADED_COMMENT: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><ThreadedComments xmlns="http://schemas.microsoft.com/office/spreadsheetml/2018/threadedcomments"><threadedComment ref="A1" dT="2026-01-05T10:00:00.00" personId="{00000000-0000-0000-0000-000000000001}" id="{00000000-0000-0000-0000-000000000002}"><text>Is this the audited figure?</text></threadedComment></ThreadedComments>"#;
const PERSONS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><personList xmlns="http://schemas.microsoft.com/office/spreadsheetml/2018/threadedcomments"><person displayName="Ann Example" id="{00000000-0000-0000-0000-000000000001}" userId="ann" providerId="None"/></personList>"#;

/// A macro-enabled workbook of the kind a finance team keeps: a visible
/// sheet whose formula reads a hidden inputs sheet, a `veryHidden` sheet, a
/// note, a threaded comment with its author list, and a VBA project. The
/// package wiring (content types, relationships) is what Excel writes.
/// `legacy_metadata` adds the internal sheet of a GlassWork export that
/// predates the manifest, which sends the import to the compatibility parser.
fn write_macro_workbook_with_hidden_sheets(path: &Path, legacy_metadata: bool) {
    let mut workbook = Workbook::new();
    let visible = workbook.add_worksheet().set_name("Summary").unwrap();
    visible.write_string(0, 0, "Doubled").unwrap();
    visible.write_formula(0, 1, "=Inputs!A1*2").unwrap();
    visible
        .insert_note(0, 0, &Note::new("original note").set_author("Ann"))
        .unwrap();
    let hidden = workbook.add_worksheet().set_name("Inputs").unwrap();
    hidden.write_number(0, 0, 10.0).unwrap();
    hidden.set_hidden(true);
    let very_hidden = workbook.add_worksheet().set_name("Lookup").unwrap();
    very_hidden.write_string(0, 0, "internal").unwrap();
    if legacy_metadata {
        let metadata = workbook
            .add_worksheet()
            .set_name("GlassWork Model Metadata")
            .unwrap();
        metadata.write_string(0, 0, "modelId").unwrap();
        metadata.write_string(0, 1, "legacy-model").unwrap();
        metadata.set_hidden(true);
    }
    workbook.save(path).unwrap();

    let workbook_xml = part(path, "xl/workbook.xml");
    let lookup = r#"<sheet name="Lookup""#;
    assert!(workbook_xml.contains(lookup), "{workbook_xml}");
    replace_parts(
        path,
        vec![
            (
                "xl/workbook.xml",
                workbook_xml.replace(lookup, &format!(r#"{lookup} state="veryHidden""#)),
            ),
            (
                "[Content_Types].xml",
                part(path, "[Content_Types].xml")
                    .replace(
                        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml",
                        "application/vnd.ms-excel.sheet.macroEnabled.main+xml",
                    )
                    .replace(
                        "</Types>",
                        "<Override PartName=\"/xl/vbaProject.bin\" ContentType=\"application/vnd.ms-office.vbaProject\"/>\
                         <Override PartName=\"/xl/threadedComments/threadedComment1.xml\" ContentType=\"application/vnd.ms-excel.threadedcomments+xml\"/>\
                         <Override PartName=\"/xl/persons/person.xml\" ContentType=\"application/vnd.ms-excel.person+xml\"/></Types>",
                    ),
            ),
            (
                "xl/_rels/workbook.xml.rels",
                part(path, "xl/_rels/workbook.xml.rels").replace(
                    "</Relationships>",
                    "<Relationship Id=\"rIdVba\" Type=\"http://schemas.microsoft.com/office/2006/relationships/vbaProject\" Target=\"vbaProject.bin\"/>\
                     <Relationship Id=\"rIdPersons\" Type=\"http://schemas.microsoft.com/office/2017/10/relationships/person\" Target=\"persons/person.xml\"/></Relationships>",
                ),
            ),
            (
                "xl/worksheets/_rels/sheet1.xml.rels",
                part(path, "xl/worksheets/_rels/sheet1.xml.rels").replace(
                    "</Relationships>",
                    "<Relationship Id=\"rIdThreaded\" Type=\"http://schemas.microsoft.com/office/2017/10/relationships/threadedComment\" Target=\"../threadedComments/threadedComment1.xml\"/></Relationships>",
                ),
            ),
            (
                "xl/threadedComments/threadedComment1.xml",
                THREADED_COMMENT.to_string(),
            ),
            ("xl/persons/person.xml", PERSONS.to_string()),
        ],
    );
    crate::ooxml::rewrite_zip_with_replacements(
        path,
        path,
        BTreeMap::from([("xl/vbaProject.bin".to_string(), MACRO_PROJECT.to_vec())]),
    )
    .unwrap();
}

/// The streaming import, an edit on a hidden sheet, the in-place export and
/// the streaming import again: hidden and `veryHidden` sheets stay so, the
/// macro project, threaded comment, author list and original note come back
/// byte for byte, and the visible formula that reads the hidden sheet shows
/// the edited input. Before this, each of these was proven on the
/// compatibility import or on one stage alone.
#[test]
fn a_macro_workbook_with_hidden_sheets_and_comments_survives_an_edit() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("finance.xlsm");
    write_macro_workbook_with_hidden_sheets(&source, false);
    let expected_visibility = BTreeMap::from(
        [
            ("Summary", "visible"),
            ("Inputs", "hidden"),
            ("Lookup", "veryHidden"),
        ]
        .map(|(sheet, state)| (sheet.to_string(), state.to_string())),
    );

    let model_id = import(dir.path(), &source);
    assert_eq!(sheet_visibility(&model_id), expected_visibility);
    apply(&model_id, vec![set_cells("Inputs", vec![text("A1", "21")])]);

    let exported = dir.path().join("finance-edited.xlsm");
    let message = export(&model_id, &exported);
    assert!(lossless(&message), "{message}");
    evict_session(&model_id);

    for retained in [
        "xl/vbaProject.bin",
        "xl/threadedComments/threadedComment1.xml",
        "xl/persons/person.xml",
        "xl/comments1.xml",
    ] {
        assert_eq!(
            part_bytes(&exported, retained),
            part_bytes(&source, retained),
            "{retained} must come back byte for byte"
        );
    }
    let content_types = part(&exported, "[Content_Types].xml");
    assert!(content_types.contains("macroEnabled"), "{content_types}");
    assert!(
        content_types.contains("application/vnd.ms-office.vbaProject"),
        "{content_types}"
    );
    let workbook_xml = part(&exported, "xl/workbook.xml");
    let sheet_element = |name: &str| {
        let start = workbook_xml
            .find(&format!(r#"<sheet name="{name}""#))
            .unwrap_or_else(|| panic!("{name}: {workbook_xml}"));
        let end = start + workbook_xml[start..].find("/>").unwrap();
        workbook_xml[start..end].to_string()
    };
    assert!(!sheet_element("Summary").contains("state="));
    assert!(sheet_element("Inputs").contains(r#"state="hidden""#));
    assert!(sheet_element("Lookup").contains(r#"state="veryHidden""#));

    let reopened = import(&dir.path().join("reopen"), &exported);
    assert_eq!(sheet_visibility(&reopened), expected_visibility);
    let cells = projected(&reopened);
    evict_session(&reopened);
    assert_eq!(cells["Inputs!A1"].0, "21");
    assert_eq!(
        cells["Summary!B1"],
        ("42".to_string(), Some("=Inputs!A1*2".to_string()))
    );
    assert_eq!(cells["Lookup!A1"].0, "internal");
}

/// Import as the host does when the streaming importer declines a workbook:
/// the compatibility parser's sheets and metadata become the model.
fn import_through_compatibility(dir: &Path, source: &Path) -> String {
    let _ = init_with_connection(rusqlite::Connection::open_in_memory().unwrap());
    let declined = crate::spreadsheet::import_spreadsheet_file_streaming(
        crate::spreadsheet::SpreadsheetFileImportRequest {
            model_root: &dir.join("models"),
            path: source,
            project_id: None,
            session_id: None,
            title: "Fidelity".into(),
        },
        &SpreadsheetOperationContext::default(),
    )
    .unwrap();
    assert!(declined.is_none(), "this workbook must take the fallback");
    try_compatibility_import(dir, source).unwrap()
}

/// The compatibility importer alone, or the reason it refused.
fn try_compatibility_import(dir: &Path, source: &Path) -> Result<String, String> {
    use crate::storage::spreadsheet_model::{
        create_model, SpreadsheetModelCreateInput, SpreadsheetModelSheetInput,
    };
    let imported =
        crate::artifact_import::parse_spreadsheet_workbook_model(source.to_str().unwrap())?;
    create_model(
        &dir.join("models"),
        SpreadsheetModelCreateInput {
            project_id: None,
            session_id: None,
            title: "Fidelity".into(),
            source_path: Some(source.to_string_lossy().into_owned()),
            format: "xlsm".into(),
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
            // As the application's own compatibility import passes them.
            sources: imported
                .provenance_sources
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
            imported_metadata: imported.provenance_metadata,
        },
    )
    .map(|created| created.model_id)
    .map_err(|error| error.to_string())
}

/// The same lifecycle as the streaming test above, on the other importer.
/// A workbook the streaming importer declines must keep its macro project,
/// comments and sheet visibility through an edit and an in-place export
/// exactly as one it accepts does.
#[test]
fn a_macro_workbook_survives_an_edit_on_the_compatibility_import_too() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("legacy-finance.xlsm");
    write_macro_workbook_with_hidden_sheets(&source, true);
    let expected_visibility = BTreeMap::from(
        [
            ("Summary", "visible"),
            ("Inputs", "hidden"),
            ("Lookup", "veryHidden"),
        ]
        .map(|(sheet, state)| (sheet.to_string(), state.to_string())),
    );

    let model_id = import_through_compatibility(dir.path(), &source);
    assert_eq!(sheet_visibility(&model_id), expected_visibility);
    apply(&model_id, vec![set_cells("Inputs", vec![text("A1", "21")])]);

    let exported = dir.path().join("legacy-finance-edited.xlsm");
    let message = export(&model_id, &exported);
    assert!(lossless(&message), "{message}");
    let cells = projected(&model_id);
    evict_session(&model_id);
    assert_eq!(cells["Inputs!A1"].0, "21");
    assert_eq!(
        cells["Summary!B1"],
        ("42".to_string(), Some("=Inputs!A1*2".to_string()))
    );

    for retained in [
        "xl/vbaProject.bin",
        "xl/threadedComments/threadedComment1.xml",
        "xl/persons/person.xml",
        "xl/comments1.xml",
    ] {
        assert_eq!(
            part_bytes(&exported, retained),
            part_bytes(&source, retained),
            "{retained} must come back byte for byte"
        );
    }
    let content_types = part(&exported, "[Content_Types].xml");
    assert!(content_types.contains("macroEnabled"), "{content_types}");
    let workbook_xml = part(&exported, "xl/workbook.xml");
    assert!(
        workbook_xml.contains(r#"<sheet name="Lookup" state="veryHidden""#),
        "{workbook_xml}"
    );

    let reopened =
        crate::artifact_import::parse_spreadsheet_workbook_model(exported.to_str().unwrap())
            .unwrap();
    let rows = |name: &str| {
        &reopened
            .sheets
            .iter()
            .find(|sheet| sheet.name == name)
            .unwrap_or_else(|| panic!("{name} is missing after the export"))
            .rows
    };
    assert_eq!(rows("Inputs")[0][0], "21");
    assert_eq!(rows("Summary")[0][1], "42");
    assert_eq!(rows("Lookup")[0][0], "internal");
}

/// An array formula is the same text as an ordinary one with a different
/// meaning: Excel evaluates `<f t="array">` over whole ranges and a plain
/// `<f>` one cell at a time. The model holds only the text, so an export
/// that re-serialized a recalculated cell from the model turned every array
/// formula it touched into an ordinary one. The tag is the package's to
/// keep while the formula is unchanged; a formula the user rewrote is new.
#[test]
fn a_recalculated_array_formula_is_still_an_array_formula() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("array.xlsx");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet().set_name("Data").unwrap();
    sheet.write_number(0, 0, 1.0).unwrap();
    sheet.write_number(1, 0, 2.0).unwrap();
    sheet
        .write_array_formula(0, 2, 0, 2, "=SUM(A1:A2*A1:A2)")
        .unwrap();
    sheet
        .write_array_formula(1, 2, 1, 2, "=SUM(A1:A2*2)")
        .unwrap();
    workbook.save(&source).unwrap();
    let kept = r#"<f t="array" ref="C1">SUM(A1:A2*A1:A2)</f>"#;
    let rewritten = r#"<f t="array" ref="C2">SUM(A1:A2*2)</f>"#;
    let source_xml = part(&source, "xl/worksheets/sheet1.xml");
    assert!(source_xml.contains(kept), "{source_xml}");
    assert!(source_xml.contains(rewritten), "{source_xml}");

    let model_id = import(dir.path(), &source);
    apply(
        &model_id,
        vec![set_cells(
            "Data",
            vec![text("A2", "10"), formula("C2", "=SUM(A1:A2)")],
        )],
    );
    let exported = dir.path().join("array-edited.xlsx");
    export(&model_id, &exported);
    let cells = projected(&model_id);
    evict_session(&model_id);
    assert_eq!(cells["Data!C1"].0, "101");

    let sheet_xml = part(&exported, "xl/worksheets/sheet1.xml");
    assert_eq!(
        cell_xml(&sheet_xml, "C1"),
        format!(r#"<c r="C1">{kept}<v>101</v></c>"#)
    );
    assert_eq!(
        cell_xml(&sheet_xml, "C2"),
        r#"<c r="C2"><f>SUM(A1:A2)</f><v>11</v></c>"#
    );
}

/// A multi-cell array formula owns the cells it spills into. Three things
/// used to go wrong after an input changed: the cached spill values,
/// imported as constants, blocked the formula into `#SPILL!`; a spill cell
/// kept its old value because only formula cells were read back; and a
/// formula reading a spill cell never recalculated, because no dependency
/// edge leads from a cell that holds no formula.
#[test]
fn a_multi_cell_array_formula_recalculates_with_its_readers() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("spill.xlsx");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet().set_name("Data").unwrap();
    sheet.write_number(0, 1, 1.0).unwrap();
    sheet.write_number(1, 1, 2.0).unwrap();
    sheet.write_array_formula(0, 2, 1, 2, "=B1:B2*2").unwrap();
    sheet.write_formula(0, 3, "=C2*3").unwrap();
    sheet.write_formula(3, 0, "=SUM(C1:C2)").unwrap();
    workbook.save(&source).unwrap();
    // The writer caches zeros; give the file the values Excel would.
    let array = r#"<f t="array" ref="C1:C2">B1:B2*2</f>"#;
    let sheet_xml = part(&source, "xl/worksheets/sheet1.xml");
    let cached = sheet_xml
        .replace(&format!("{array}<v>0</v>"), &format!("{array}<v>2</v>"))
        .replace(r#"<c r="C2"><v>0</v></c>"#, r#"<c r="C2"><v>4</v></c>"#)
        .replace("<f>C2*3</f><v>0</v>", "<f>C2*3</f><v>12</v>")
        .replace("<f>SUM(C1:C2)</f><v>0</v>", "<f>SUM(C1:C2)</f><v>6</v>");
    assert_eq!(cached.matches("<v>0</v>").count(), 0, "{cached}");
    replace_parts(&source, vec![("xl/worksheets/sheet1.xml", cached)]);

    let values = |model_id: &str| {
        let cells = projected(model_id);
        ["C1", "C2", "D1", "A4"].map(|cell| {
            cells
                .get(&format!("Data!{cell}"))
                .map(|(display, _)| display.clone())
                .unwrap_or_default()
        })
    };
    let model_id = import(dir.path(), &source);
    assert_eq!(values(&model_id), ["2", "4", "12", "6"], "as imported");

    apply(&model_id, vec![set_cells("Data", vec![text("B2", "10")])]);
    assert_eq!(values(&model_id), ["2", "20", "60", "22"], "after the edit");

    let exported = dir.path().join("spill-edited.xlsx");
    let message = export(&model_id, &exported);
    assert!(lossless(&message), "{message}");
    evict_session(&model_id);
    let sheet_xml = part(&exported, "xl/worksheets/sheet1.xml");
    assert_eq!(
        cell_xml(&sheet_xml, "C1"),
        format!(r#"<c r="C1">{array}<v>2</v></c>"#)
    );
    assert_eq!(cell_xml(&sheet_xml, "C2"), r#"<c r="C2"><v>20</v></c>"#);

    let reopened = import(&dir.path().join("reopen"), &exported);
    assert_eq!(values(&reopened), ["2", "20", "60", "22"], "reopened");
    evict_session(&reopened);
}

/// The cells the model records as filled by an array formula, each with the
/// number of rows recording it.
fn recorded_spill_cells(model_id: &str) -> Vec<(String, i64)> {
    let result = query_model(
        model_id,
        "SELECT cell_ref, COUNT(*) FROM spill_cells GROUP BY cell_ref ORDER BY cell_ref",
        100_000,
    )
    .unwrap();
    result
        .rows
        .into_iter()
        .map(|row| {
            (
                row[0].as_str().unwrap().to_string(),
                row[1].as_i64().unwrap(),
            )
        })
        .collect()
}

/// A workbook with one sheet, Data, filled by `build`, whose worksheet XML
/// is then edited by `claims`: each (written, replacement) pair must match
/// once. `compatibility` adds the sheet that makes the streaming importer
/// decline the file.
fn array_claims_workbook(
    dir: &Path,
    compatibility: bool,
    build: &dyn Fn(&mut rust_xlsxwriter::Worksheet),
    claims: &[(&str, &str)],
) -> PathBuf {
    let source = dir.join("claims.xlsx");
    let mut workbook = Workbook::new();
    build(workbook.add_worksheet().set_name("Data").unwrap());
    if compatibility {
        let metadata = workbook
            .add_worksheet()
            .set_name("GlassWork Model Metadata")
            .unwrap();
        metadata.write_string(0, 0, "modelId").unwrap();
        metadata.set_hidden(true);
    }
    workbook.save(&source).unwrap();
    let mut sheet_xml = part(&source, "xl/worksheets/sheet1.xml");
    for (written, replacement) in claims {
        assert_eq!(
            sheet_xml.matches(written).count(),
            1,
            "{written}: {sheet_xml}"
        );
        sheet_xml = sheet_xml.replace(written, replacement);
    }
    replace_parts(&source, vec![("xl/worksheets/sheet1.xml", sheet_xml)]);
    source
}

/// Import through the named importer, or the reason it refused.
fn try_import(dir: &Path, source: &Path, compatibility: bool) -> Result<String, String> {
    try_import_within(
        dir,
        source,
        compatibility,
        &SpreadsheetOperationContext::default(),
    )
}

fn try_import_within(
    dir: &Path,
    source: &Path,
    compatibility: bool,
    context: &SpreadsheetOperationContext,
) -> Result<String, String> {
    let _ = init_with_connection(rusqlite::Connection::open_in_memory().unwrap());
    if compatibility {
        return try_compatibility_import(dir, source);
    }
    crate::spreadsheet::import_spreadsheet_file_streaming(
        crate::spreadsheet::SpreadsheetFileImportRequest {
            model_root: &dir.join("models"),
            path: source,
            project_id: None,
            session_id: None,
            title: "Fidelity".into(),
        },
        context,
    )
    .map(|created| created.expect("xlsx takes the streaming import").model_id)
}

fn no_model_was_left(dir: &Path) -> bool {
    let models = dir.join("models");
    !models.exists() || std::fs::read_dir(models).unwrap().next().is_none()
}

fn shown(model_id: &str, cells: &[&str]) -> Vec<String> {
    let projected = projected(model_id);
    cells
        .iter()
        .map(|cell| {
            projected
                .get(&format!("Data!{cell}"))
                .map(|(display, _)| display.clone())
                .unwrap_or_default()
        })
        .collect()
}

/// An array range is a claim the file makes, and a file can claim the whole
/// grid in a few bytes. Importing it must cost what the stored cells cost,
/// own exactly the stored values inside it, and keep working through an
/// edit, a save and a reopen, on both importers.
#[test]
fn a_full_grid_array_range_owns_only_the_cells_the_file_stored() {
    for compatibility in [false, true] {
        let dir = tempdir().unwrap();
        let source = array_claims_workbook(
            dir.path(),
            compatibility,
            &|sheet| {
                sheet.write_array_formula(0, 0, 1, 0, "=E1:E2*2").unwrap();
                sheet.write_number(0, 4, 1.0).unwrap();
                sheet.write_number(1, 4, 2.0).unwrap();
                sheet.write_number(8, 2, 7.0).unwrap();
            },
            &[
                (
                    r#"ref="A1:A2">E1:E2*2</f><v>0</v>"#,
                    r#"ref="A1:XFD1048576">E1:E2*2</f><v>2</v>"#,
                ),
                (r#"<c r="A2"><v>0</v></c>"#, r#"<c r="A2"><v>4</v></c>"#),
            ],
        );
        let label = format!("compatibility={compatibility}");
        let cells = ["A1", "A2", "E1", "E2", "C9"];

        let started = std::time::Instant::now();
        let model_id = try_import(dir.path(), &source, compatibility).unwrap();
        assert!(
            started.elapsed() < std::time::Duration::from_secs(30),
            "{label}: the import expanded a declared range"
        );
        // Every stored value inside the range, once each: by declaration
        // they are all the formula's, its inputs and the stray 7 included.
        assert_eq!(
            recorded_spill_cells(&model_id),
            [("A2", 1), ("C9", 1), ("E1", 1), ("E2", 1)]
                .map(|(cell, rows)| (cell.to_string(), rows)),
            "{label}"
        );
        assert_eq!(
            shown(&model_id, &cells),
            ["2", "4", "1", "2", "7"],
            "{label}"
        );

        // The formula fills two cells. The values it does not fill are
        // values again, not lost: the inputs still feed it.
        apply(&model_id, vec![set_cells("Data", vec![text("E2", "10")])]);
        assert_eq!(
            shown(&model_id, &cells),
            ["2", "20", "1", "10", "7"],
            "{label}"
        );
        assert_eq!(
            recorded_spill_cells(&model_id),
            [("A2".to_string(), 1)],
            "{label}"
        );

        let exported = dir.path().join("claims-edited.xlsx");
        export(&model_id, &exported);
        evict_session(&model_id);
        assert_eq!(
            shown(&model_id, &cells),
            ["2", "20", "1", "10", "7"],
            "{label}, saved"
        );

        let reopened = import(&dir.path().join("reopen"), &exported);
        assert_eq!(
            shown(&reopened, &cells),
            ["2", "20", "1", "10", "7"],
            "{label}, reopened"
        );
        apply(&reopened, vec![set_cells("Data", vec![text("E1", "3")])]);
        assert_eq!(
            shown(&reopened, &cells),
            ["6", "20", "3", "10", "7"],
            "{label}, reopened"
        );
        evict_session(&reopened);
    }
}

/// Ranges that share no cell each own their own cells, wherever they sit:
/// side by side, in a column another range used higher up, or far apart.
#[test]
fn disjoint_array_ranges_each_fill_their_own_cells() {
    for compatibility in [false, true] {
        let dir = tempdir().unwrap();
        let source = array_claims_workbook(
            dir.path(),
            compatibility,
            &|sheet| {
                sheet.write_number(0, 1, 1.0).unwrap();
                sheet.write_number(1, 1, 2.0).unwrap();
                sheet.write_array_formula(0, 2, 1, 2, "=B1:B2*2").unwrap();
                sheet.write_array_formula(0, 3, 1, 3, "=B1:B2*3").unwrap();
                sheet.write_array_formula(3, 2, 4, 2, "=B1:B2+1").unwrap();
                sheet
                    .write_array_formula(99, 25, 100, 25, "=B1:B2+5")
                    .unwrap();
                sheet
                    .write_array_formula(6, 0, 6, 0, "=SUM(C1:D2)")
                    .unwrap();
            },
            &[],
        );
        let label = format!("compatibility={compatibility}");
        let cells = ["C1", "C2", "D1", "D2", "C4", "C5", "Z100", "Z101", "A7"];
        let model_id = try_import(dir.path(), &source, compatibility).unwrap();
        assert_eq!(
            recorded_spill_cells(&model_id),
            ["C2", "C5", "D2", "Z101"].map(|cell| (cell.to_string(), 1)),
            "{label}"
        );
        apply(&model_id, vec![set_cells("Data", vec![text("B2", "10")])]);
        assert_eq!(
            shown(&model_id, &cells),
            ["2", "20", "3", "30", "2", "11", "6", "15", "55"],
            "{label}"
        );
        assert_eq!(
            recorded_spill_cells(&model_id),
            ["C2", "C5", "D2", "Z101"].map(|cell| (cell.to_string(), 1)),
            "{label}"
        );

        let exported = dir.path().join("disjoint-edited.xlsx");
        export(&model_id, &exported);
        evict_session(&model_id);
        let reopened = import(&dir.path().join("reopen"), &exported);
        apply(&reopened, vec![set_cells("Data", vec![text("B1", "0")])]);
        assert_eq!(
            shown(&reopened, &cells),
            ["0", "20", "0", "30", "1", "11", "5", "15", "50"],
            "{label}, reopened"
        );
        evict_session(&reopened);
    }
}

/// A declaration that is not a range its formula can fill stops the import
/// with the sheet, the formula and the reason. Nothing is repaired, nothing
/// is imported without it, and no workbook is left behind.
#[test]
fn an_array_declaration_that_cannot_be_right_stops_the_import() {
    let array = r#"ref="C1:C2">B1:B2*2</f>"#;
    let second = r#"ref="E1:E2">B1:B2*3</f>"#;
    for (claims, reason) in [
        (vec![(array, r#"ref="C2:C1">B1:B2*2</f>"#)], "in C1 declares the range 'C2:C1', which is written from its last cell to its first"),
        (vec![(array, r#"ref="B1:C2">B1:B2*2</f>"#)], "in C1 declares the range 'B1:C2', which does not start at the formula's own cell"),
        (vec![(array, r#"ref="C2:C3">B1:B2*2</f>"#)], "in C1 declares the range 'C2:C3', which does not start at the formula's own cell"),
        (vec![(array, r#"ref="C1:XFE2">B1:B2*2</f>"#)], "in C1 declares the range 'C1:XFE2', which reaches past the last cell of a sheet"),
        (vec![(array, r#"ref="C1:C1048577">B1:B2*2</f>"#)], "in C1 declares the range 'C1:C1048577', which reaches past the last cell of a sheet"),
        (vec![(array, r#"ref="C1:C99999999999999999999999999">B1:B2*2</f>"#)], "which reaches past the last cell of a sheet"),
        (vec![(array, r#"ref="C1:">B1:B2*2</f>"#)], "in C1 declares the range 'C1:', which is not a cell range"),
        (vec![(array, r#"ref="">B1:B2*2</f>"#)], "in C1 declares the range '', which is not a cell range"),
        (vec![(array, r#"ref="Data!C1:C2">B1:B2*2</f>"#)], "which is not a cell range"),
        // Nested, overlapping, and the same range claimed twice over.
        (vec![(array, r#"ref="C1:F9">B1:B2*2</f>"#)], "in E1 declares the range 'E1:E2', which shares cells with the array formula in C1"),
        (vec![(second, r#"ref="E1:XFD1048576">B1:B2*3</f>"#), (array, r#"ref="C1:XFD1">B1:B2*2</f>"#)], "in E1 declares the range 'E1:XFD1048576', which shares cells with the array formula in C1"),
    ] {
        for compatibility in [false, true] {
            let dir = tempdir().unwrap();
            let source = array_claims_workbook(
                dir.path(),
                compatibility,
                &|sheet| {
                    sheet.write_number(0, 1, 1.0).unwrap();
                    sheet.write_number(1, 1, 2.0).unwrap();
                    sheet.write_array_formula(0, 2, 1, 2, "=B1:B2*2").unwrap();
                    sheet.write_array_formula(0, 4, 1, 4, "=B1:B2*3").unwrap();
                },
                &claims,
            );
            let error = try_import(dir.path(), &source, compatibility).unwrap_err();
            assert!(
                error.contains("worksheet 'Data'") && error.contains(reason),
                "compatibility={compatibility} {claims:?}: {error}"
            );
            assert!(error.chars().count() < 300, "{error}");
            assert!(no_model_was_left(dir.path()), "{claims:?}");
        }
    }
}

/// A limit on formula cells counts array formulas as the workbook's
/// structure is read, before any cell is stored, and a refused import
/// leaves nothing behind.
#[test]
fn a_formula_budget_stops_an_array_heavy_import_before_it_stores_anything() {
    use crate::spreadsheet::operation::{SpreadsheetCancellationToken, SpreadsheetOperationLimits};
    let dir = tempdir().unwrap();
    let source = array_claims_workbook(
        dir.path(),
        false,
        &|sheet| {
            for row in 0..8 {
                sheet.write_array_formula(row, 0, row, 1, "=1+1").unwrap();
            }
        },
        &[],
    );
    let within = |limit| {
        SpreadsheetOperationContext::new(
            SpreadsheetCancellationToken::default(),
            SpreadsheetOperationLimits {
                max_formula_cells: Some(limit),
                ..SpreadsheetOperationLimits::default()
            },
        )
    };
    let error = try_import_within(dir.path(), &source, false, &within(7)).unwrap_err();
    assert!(error.contains("spreadsheet_formula_cell_limit"), "{error}");
    assert!(no_model_was_left(dir.path()));
    let model_id = try_import_within(dir.path(), &source, false, &within(8)).unwrap();
    assert_eq!(recorded_spill_cells(&model_id).len(), 8);
}

/// A stored cell belongs to the formula the file declared for it, and to
/// no other. Here the engine cannot evaluate that formula, so it fills
/// nothing; a second formula's result reaches the same cell. That formula
/// does not own the cell: the stored value stays and it reports the
/// obstruction, as it would in Excel.
#[test]
fn a_stored_spill_cell_is_claimed_only_by_the_formula_that_declared_it() {
    for compatibility in [false, true] {
        let label = format!("compatibility={compatibility}");
        let dir = tempdir().unwrap();
        let source = array_claims_workbook(
            dir.path(),
            compatibility,
            &|sheet| {
                sheet.write_number(0, 0, 1.0).unwrap();
                sheet.write_number(0, 1, 2.0).unwrap();
                sheet.write_number(0, 2, 3.0).unwrap();
                sheet
                    .write_array_formula(2, 2, 3, 2, "=NOSUCHFUNCTION(B1:B2)")
                    .unwrap();
                sheet.write_array_formula(3, 0, 3, 0, "=A1:C1*1").unwrap();
            },
            &[(r#"<c r="C4"><v>0</v></c>"#, r#"<c r="C4"><v>8</v></c>"#)],
        );
        let model_id = try_import(dir.path(), &source, compatibility).unwrap();
        assert_eq!(
            recorded_spill_cells(&model_id),
            [("C4".to_string(), 1)],
            "{label}"
        );
        let check = |when: &str| {
            assert_eq!(
                shown(&model_id, &["C4", "A4", "B4", "A1", "B1", "C1"]),
                ["8", "#SPILL!", "", "1", "2", "3"],
                "{label}, {when}"
            );
        };
        apply(&model_id, vec![set_cells("Data", vec![text("F9", "x")])]);
        check("after the first recalculation");
        // The same after the session is rebuilt from what was stored.
        evict_session(&model_id);
        apply(&model_id, vec![set_cells("Data", vec![text("F9", "y")])]);
        check("after a reload");
        evict_session(&model_id);
    }
}

/// What happens where a formula's result meets cells it does not own. An
/// ordinary value is never overwritten: the formula reports the obstruction
/// and the value stays. A formula written inside another's range keeps its
/// own result and obstructs it. Nothing the file stored is lost.
#[test]
fn a_spill_never_takes_a_cell_it_does_not_own() {
    for compatibility in [false, true] {
        let label = format!("compatibility={compatibility}");

        // The file declares D1:D2, the formula's result is three cells, and
        // D3 holds an ordinary value outside the declared range.
        let dir = tempdir().unwrap();
        let source = array_claims_workbook(
            dir.path(),
            compatibility,
            &|sheet| {
                for row in 0..3 {
                    sheet.write_number(row, 1, f64::from(row + 1)).unwrap();
                }
                sheet.write_array_formula(0, 3, 1, 3, "=B1:B3*1").unwrap();
                sheet.write_number(2, 3, 99.0).unwrap();
            },
            &[
                (r#"B1:B3*1</f><v>0</v>"#, r#"B1:B3*1</f><v>1</v>"#),
                (r#"<c r="D2"><v>0</v></c>"#, r#"<c r="D2"><v>2</v></c>"#),
            ],
        );
        let model_id = try_import(dir.path(), &source, compatibility).unwrap();
        assert_eq!(
            recorded_spill_cells(&model_id),
            [("D2".to_string(), 1)],
            "{label}"
        );
        apply(&model_id, vec![set_cells("Data", vec![text("F9", "x")])]);
        assert_eq!(
            shown(&model_id, &["D1", "D2", "D3"]),
            ["#SPILL!", "2", "99"],
            "{label}: the value stays and the formula says it is blocked"
        );
        // Clearing what blocks it lets the formula fill its cells.
        apply(
            &model_id,
            vec![set_cells("Data", vec![text("D2", ""), text("D3", "")])],
        );
        assert_eq!(
            shown(&model_id, &["D1", "D2", "D3"]),
            ["1", "2", "3"],
            "{label}"
        );
        evict_session(&model_id);

        // A formula of its own inside another formula's declared range.
        let dir = tempdir().unwrap();
        let source = array_claims_workbook(
            dir.path(),
            compatibility,
            &|sheet| {
                sheet.write_number(0, 1, 1.0).unwrap();
                sheet.write_number(1, 1, 2.0).unwrap();
                sheet.write_array_formula(0, 2, 1, 2, "=B1:B2*2").unwrap();
            },
            &[(
                r#"<c r="C2"><v>0</v></c>"#,
                r#"<c r="C2"><f>B1+100</f><v>101</v></c>"#,
            )],
        );
        let model_id = try_import(dir.path(), &source, compatibility).unwrap();
        assert_eq!(recorded_spill_cells(&model_id), [], "{label}");
        apply(&model_id, vec![set_cells("Data", vec![text("B1", "5")])]);
        assert_eq!(
            shown(&model_id, &["C1", "C2"]),
            ["#SPILL!", "105"],
            "{label}: the inner formula keeps its result"
        );
        evict_session(&model_id);

        // Two formulas want C4: one declares it, one only spills into it.
        let dir = tempdir().unwrap();
        let source = array_claims_workbook(
            dir.path(),
            compatibility,
            &|sheet| {
                sheet.write_number(0, 0, 1.0).unwrap();
                sheet.write_number(0, 1, 2.0).unwrap();
                sheet.write_number(0, 2, 3.0).unwrap();
                sheet.write_number(1, 1, 4.0).unwrap();
                sheet.write_array_formula(2, 2, 3, 2, "=B1:B2*2").unwrap();
                sheet.write_array_formula(3, 0, 3, 0, "=A1:C1*1").unwrap();
            },
            &[
                (r#"B1:B2*2</f><v>0</v>"#, r#"B1:B2*2</f><v>4</v>"#),
                (r#"<c r="C4"><v>0</v></c>"#, r#"<c r="C4"><v>8</v></c>"#),
            ],
        );
        let model_id = try_import(dir.path(), &source, compatibility).unwrap();
        assert_eq!(
            recorded_spill_cells(&model_id),
            [("C4".to_string(), 1)],
            "{label}"
        );
        apply(&model_id, vec![set_cells("Data", vec![text("F9", "x")])]);
        // The formula that declared C4 keeps it; the other is blocked and
        // fills nothing. The inputs are untouched.
        assert_eq!(
            shown(&model_id, &["C3", "C4", "A4", "B4", "A1", "B1", "C1", "B2"]),
            ["4", "8", "#SPILL!", "", "1", "2", "3", "4"],
            "{label}"
        );
        evict_session(&model_id);
    }
}

/// The same for a formula typed in GlassWork: its spill cells and their
/// readers follow an input edit.
#[test]
fn an_authored_array_formula_recalculates_with_its_readers() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("authored.xlsx");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet().set_name("Data").unwrap();
    sheet.write_number(0, 0, 1.0).unwrap();
    sheet.write_number(1, 0, 2.0).unwrap();
    workbook.save(&source).unwrap();

    let model_id = import(dir.path(), &source);
    apply(
        &model_id,
        vec![set_cells(
            "Data",
            vec![formula("C1", "=A1:A2*2"), formula("E1", "=C2+1")],
        )],
    );
    let values = |model_id: &str| {
        let cells = projected(model_id);
        ["C1", "C2", "E1"].map(|cell| cells[&format!("Data!{cell}")].0.clone())
    };
    assert_eq!(values(&model_id), ["2", "4", "5"]);

    apply(&model_id, vec![set_cells("Data", vec![text("A2", "10")])]);
    assert_eq!(values(&model_id), ["2", "20", "21"]);

    // A reload reads the stored cells back. C2 is stored like a constant;
    // loaded as one it would block the formula that fills it.
    evict_session(&model_id);
    apply(&model_id, vec![set_cells("Data", vec![text("A1", "3")])]);
    assert_eq!(values(&model_id), ["6", "20", "21"], "after a reload");

    // A value the user types there is a real obstruction, and stays one
    // across a reload; clearing it lets the formula fill the cell again.
    apply(&model_id, vec![set_cells("Data", vec![text("C2", "7")])]);
    assert_eq!(values(&model_id), ["#SPILL!", "7", "8"]);
    evict_session(&model_id);
    apply(&model_id, vec![set_cells("Data", vec![text("A1", "4")])]);
    assert_eq!(
        values(&model_id),
        ["#SPILL!", "7", "8"],
        "obstructed, reloaded"
    );
    apply(&model_id, vec![set_cells("Data", vec![text("C2", "")])]);
    assert_eq!(values(&model_id), ["8", "20", "21"], "obstruction cleared");
    evict_session(&model_id);
}

/// A formula typed in GlassWork that fills several cells is saved as an
/// array formula over them by both writers. Saved as a plain formula, its
/// results were written as unrelated constants and a reopen found the
/// formula blocked by them.
#[test]
fn a_typed_array_formula_is_saved_with_the_cells_it_fills() {
    for rebuild in [false, true] {
        let dir = tempdir().unwrap();
        let source = dir.path().join("typed.xlsx");
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet().set_name("Data").unwrap();
        for row in 0..3 {
            sheet.write_number(row, 0, f64::from(row + 1)).unwrap();
        }
        workbook.save(&source).unwrap();
        let label = format!("rebuild={rebuild}");
        let model_id = import(dir.path(), &source);
        apply(
            &model_id,
            vec![set_cells("Data", vec![formula("C1", "=A1:A3*2")])],
        );
        assert_eq!(
            shown(&model_id, &["C1", "C2", "C3"]),
            ["2", "4", "6"],
            "{label}"
        );

        let saved = dir.path().join("typed-saved.xlsx");
        if rebuild {
            export_model_xlsx(&model_id, None, &saved, true).unwrap();
        } else {
            assert!(lossless(&export(&model_id, &saved)), "{label}");
        }
        evict_session(&model_id);
        let sheet_xml = part(&saved, "xl/worksheets/sheet1.xml");
        assert!(
            cell_xml(&sheet_xml, "C1").contains(r#"<f t="array" ref="C1:C3">A1:A3*2</f>"#),
            "{label}: {sheet_xml}"
        );
        assert!(
            !cell_xml(&sheet_xml, "C2").contains("<f"),
            "{label}: {sheet_xml}"
        );

        let reopened = import(&dir.path().join("reopen"), &saved);
        assert_eq!(
            recorded_spill_cells(&reopened),
            ["C2", "C3"].map(|cell| (cell.to_string(), 1)),
            "{label}"
        );
        apply(&reopened, vec![set_cells("Data", vec![text("A2", "10")])]);
        assert_eq!(
            shown(&reopened, &["C1", "C2", "C3"]),
            ["2", "20", "6"],
            "{label}: reopened, the formula still fills its cells"
        );
        evict_session(&reopened);
    }
}

/// A file's array formula whose result has grown past the range the file
/// declared is saved with the range it now fills; one that still fits is
/// saved exactly as the file wrote it.
#[test]
fn a_saved_array_range_grows_with_its_formula_and_is_otherwise_kept() {
    let array = r#"<f t="array" ref="C1:C2">OFFSET(A1,0,0,B1,1)*1</f>"#;
    let cells = ["C1", "C2", "C3", "C4"];
    let fixture = |dir: &Path| {
        array_claims_workbook(
            dir,
            false,
            &|sheet| {
                for row in 0..4 {
                    sheet.write_number(row, 0, f64::from(row + 1)).unwrap();
                }
                sheet.write_number(0, 1, 2.0).unwrap();
                sheet
                    .write_array_formula(0, 2, 1, 2, "=OFFSET(A1,0,0,B1,1)*1")
                    .unwrap();
            },
            &[
                (
                    r#"OFFSET(A1,0,0,B1,1)*1</f><v>0</v>"#,
                    r#"OFFSET(A1,0,0,B1,1)*1</f><v>1</v>"#,
                ),
                (r#"<c r="C2"><v>0</v></c>"#, r#"<c r="C2"><v>2</v></c>"#),
            ],
        )
    };

    // Grown: two cells declared, four filled.
    let dir = tempdir().unwrap();
    let model_id = import(dir.path(), &fixture(dir.path()));
    apply(&model_id, vec![set_cells("Data", vec![text("B1", "4")])]);
    assert_eq!(shown(&model_id, &cells), ["1", "2", "3", "4"]);
    let saved = dir.path().join("grown.xlsx");
    export(&model_id, &saved);
    evict_session(&model_id);
    let sheet_xml = part(&saved, "xl/worksheets/sheet1.xml");
    assert!(
        cell_xml(&sheet_xml, "C1")
            .contains(r#"<f t="array" ref="C1:C4">OFFSET(A1,0,0,B1,1)*1</f>"#),
        "{sheet_xml}"
    );
    let reopened = import(&dir.path().join("reopen"), &saved);
    apply(&reopened, vec![set_cells("Data", vec![text("B1", "3")])]);
    assert_eq!(shown(&reopened, &cells), ["1", "2", "3", ""], "reopened");
    evict_session(&reopened);

    // Shrunk to one cell: the file's own declaration still covers it.
    let dir = tempdir().unwrap();
    let model_id = import(dir.path(), &fixture(dir.path()));
    apply(&model_id, vec![set_cells("Data", vec![text("B1", "1")])]);
    assert_eq!(shown(&model_id, &cells), ["1", "", "", ""]);
    let saved = dir.path().join("shrunk.xlsx");
    export(&model_id, &saved);
    evict_session(&model_id);
    let sheet_xml = part(&saved, "xl/worksheets/sheet1.xml");
    assert!(cell_xml(&sheet_xml, "C1").contains(array), "{sheet_xml}");
    let reopened = import(&dir.path().join("reopen"), &saved);
    apply(&reopened, vec![set_cells("Data", vec![text("B1", "2")])]);
    assert_eq!(shown(&reopened, &cells), ["1", "2", "", ""], "reopened");
    evict_session(&reopened);
}

/// SUMIFS over lists fills a block of cells, which the file declares as one
/// array formula. A criterion that is one named cell stays an ordinary formula.
#[test]
fn sumifs_over_lists_is_saved_as_one_array_formula() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("lists.xlsx");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet().set_name("Data").unwrap();
    for (row, (name, region, amount)) in [
        ("Ana", "N", 10.0),
        ("Ben", "N", 20.0),
        ("Ana", "S", 30.0),
        ("Cy", "S", 40.0),
    ]
    .into_iter()
    .enumerate()
    {
        let row = row as u32;
        sheet.write_string(row, 0, name).unwrap();
        sheet.write_string(row, 1, region).unwrap();
        sheet.write_number(row, 2, amount).unwrap();
    }
    workbook.define_name("Who", "=Data!$A$1").unwrap();
    workbook.save(&source).unwrap();

    let model_id = import(dir.path(), &source);
    let grid = r#"SUMIFS(C1:C4,A1:A4,{"Ana","Ben","Cy"},B1:B4,{"N";"S"})"#;
    apply(
        &model_id,
        vec![set_cells(
            "Data",
            vec![
                formula("E1", &format!("={grid}")),
                formula("E4", "=SUMIFS(C1:C4,A1:A4,Who)"),
            ],
        )],
    );
    let cells = ["E1", "F1", "G1", "E2", "F2", "G2", "E4"];
    assert_eq!(
        shown(&model_id, &cells),
        ["10", "20", "0", "30", "0", "40", "40"]
    );
    let saved = dir.path().join("lists-saved.xlsx");
    export(&model_id, &saved);
    evict_session(&model_id);
    let sheet_xml = part(&saved, "xl/worksheets/sheet1.xml");
    let written = grid.replace('"', "&quot;");
    assert!(
        cell_xml(&sheet_xml, "E1").contains(&format!(r#"<f t="array" ref="E1:G2">{written}</f>"#)),
        "{sheet_xml}"
    );
    assert!(
        cell_xml(&sheet_xml, "E4").contains("<f>SUMIFS(C1:C4,A1:A4,Who)</f>"),
        "{sheet_xml}"
    );

    let reopened = import(&dir.path().join("reopen"), &saved);
    apply(&reopened, vec![set_cells("Data", vec![text("C2", "25")])]);
    assert_eq!(
        shown(&reopened, &cells),
        ["10", "25", "0", "30", "0", "40", "40"],
        "reopened"
    );
    evict_session(&reopened);
}

/// These sums return one number, but scalar evaluation of the inner
/// criterion range on reopen would silently use only one criterion.
#[test]
fn scalar_sums_over_criteria_ranges_save_their_array_semantics() {
    let cases = [
        ("G1", "SUM(COUNTIF(A1:A4,A1:A4))", 6, true),
        ("G2", "SUM(SUMIF(A1:A4,E6:E7,C1:C4))", 80, true),
        ("G3", "SUM(SUMIFS(C1:C4,A1:A4,E6:E7))", 80, true),
        ("G4", "SUM(C1:C4)", 100, false),
        ("G5", "SUM(COUNTIF(A1:A4,E6))", 2, false),
        ("G6", "SUM(SUMIFS(C1:C4,A1:A4,E6:$E$6))", 40, false),
        ("G7", "SUMPRODUCT(COUNTIF(A1:A4,A1:A4))", 6, false),
    ];
    for rebuild in [false, true] {
        let dir = tempdir().unwrap();
        let source = dir.path().join("criteria.xlsx");
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet().set_name("Data").unwrap();
        for (row, (name, amount)) in [("Ana", 10.0), ("Ben", 20.0), ("Ana", 30.0), ("Cy", 40.0)]
            .into_iter()
            .enumerate()
        {
            sheet.write_string(row as u32, 0, name).unwrap();
            sheet.write_number(row as u32, 2, amount).unwrap();
        }
        sheet.write_string(5, 4, "Ana").unwrap();
        sheet.write_string(6, 4, "Cy").unwrap();
        workbook.save(&source).unwrap();
        let model_id = import(dir.path(), &source);
        let edits = cases
            .iter()
            .map(|(cell, body, _, _)| formula(cell, &format!("={body}")))
            .collect();
        apply(&model_id, vec![set_cells("Data", edits)]);
        let saved = dir.path().join(if rebuild {
            "rebuilt-sums.xlsx"
        } else {
            "retained-sums.xlsx"
        });
        if rebuild {
            super::rebuild_verified_model_for_test(&model_id, &saved);
            assert_strict_package(&saved);
            keep_for_outside_checkers(&saved);
        } else {
            assert!(lossless(&export(&model_id, &saved)));
        }
        evict_session(&model_id);
        let xml = part(&saved, "xl/worksheets/sheet1.xml");
        for (address, body, value, is_array) in cases {
            let tag = if is_array {
                format!(r#"<f t="array" ref="{address}">"#)
            } else {
                "<f>".to_string()
            };
            let cell = cell_xml(&xml, address);
            assert!(
                cell.contains(&format!("{tag}{body}</f>")),
                "rebuild={rebuild}: {cell}"
            );
            let cached = cell
                .split_once("<v>")
                .and_then(|(_, rest)| rest.split_once("</v>"))
                .and_then(|(number, _)| number.parse::<f64>().ok());
            assert_eq!(cached, Some(f64::from(value)), "rebuild={rebuild}: {cell}");
        }
        let reopened = import(&dir.path().join("reopened"), &saved);
        assert!(recorded_spill_cells(&reopened).is_empty());
        apply(&reopened, vec![set_cells("Data", vec![text("C4", "50")])]);
        assert_eq!(
            shown(&reopened, &["G1", "G2", "G3", "G4"]),
            ["6", "90", "90", "110"]
        );
        evict_session(&reopened);
    }
}

/// A function newer than the original file format is saved with the prefix
/// a file needs, by both writers. Saved as it is read, Excel shows #NAME?.
#[test]
fn newer_functions_are_saved_as_a_file_spells_them() {
    for rebuild in [false, true] {
        let dir = tempdir().unwrap();
        let source = dir.path().join("newer.xlsx");
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet().set_name("Data").unwrap();
        sheet.write_number(0, 1, 3.0).unwrap();
        workbook.save(&source).unwrap();
        let label = format!("rebuild={rebuild}");
        let model_id = import(dir.path(), &source);
        apply(
            &model_id,
            vec![set_cells(
                "Data",
                vec![
                    formula("C1", "=SEQUENCE(B1)"),
                    formula("D1", "=SUM(SEQUENCE(B1))+SUM(B1:B1)"),
                ],
            )],
        );
        assert_eq!(
            shown(&model_id, &["C1", "C3", "D1"]),
            ["1", "3", "9"],
            "{label}"
        );

        let saved = dir.path().join("newer-saved.xlsx");
        if rebuild {
            export_model_xlsx(&model_id, None, &saved, true).unwrap();
        } else {
            export(&model_id, &saved);
        }
        evict_session(&model_id);
        let sheet_xml = part(&saved, "xl/worksheets/sheet1.xml");
        assert!(
            cell_xml(&sheet_xml, "C1")
                .contains(r#"<f t="array" ref="C1:C3">_xlfn.SEQUENCE(B1)</f>"#),
            "{label}: {sheet_xml}"
        );
        assert!(
            cell_xml(&sheet_xml, "D1").contains("<f>SUM(_xlfn.SEQUENCE(B1))+SUM(B1:B1)</f>"),
            "{label}: {sheet_xml}"
        );

        // Read back, the functions are the ones typed.
        let reopened = import(&dir.path().join("reopen"), &saved);
        apply(&reopened, vec![set_cells("Data", vec![text("B1", "2")])]);
        assert_eq!(
            shown(&reopened, &["C1", "C2", "C3", "D1"]),
            ["1", "2", "", "5"],
            "{label}"
        );
        let formulas = projected(&reopened);
        assert_eq!(
            formulas
                .get("Data!C1")
                .and_then(|(_, formula)| formula.as_deref()),
            Some("=SEQUENCE(B1)"),
            "{label}"
        );
        evict_session(&reopened);
    }
}

/// A file's dynamic array formula is still one after it recalculates: its
/// cell keeps the marker that makes it dynamic, its range follows what it
/// fills, and the package's cell metadata is untouched.
#[test]
fn a_files_dynamic_array_formula_stays_dynamic() {
    let dir = tempdir().unwrap();
    let source = array_claims_workbook(
        dir.path(),
        false,
        &|sheet| {
            sheet.write_number(0, 1, 2.0).unwrap();
            sheet
                .write_dynamic_array_formula(0, 2, 1, 2, "=SEQUENCE(B1)")
                .unwrap();
        },
        &[
            (r#"SEQUENCE(B1)</f><v>0</v>"#, r#"SEQUENCE(B1)</f><v>1</v>"#),
            (r#"<c r="C2"><v>0</v></c>"#, r#"<c r="C2"><v>2</v></c>"#),
        ],
    );
    let written = part(&source, "xl/worksheets/sheet1.xml");
    assert_eq!(
        cell_xml(&written, "C1"),
        r#"<c r="C1" cm="1"><f t="array" ref="C1:C2">_xlfn.SEQUENCE(B1)</f><v>1</v></c>"#
    );
    let metadata = part_bytes(&source, "xl/metadata.xml");

    let model_id = import(dir.path(), &source);
    apply(&model_id, vec![set_cells("Data", vec![text("B1", "4")])]);
    assert_eq!(
        shown(&model_id, &["C1", "C2", "C3", "C4"]),
        ["1", "2", "3", "4"]
    );
    let saved = dir.path().join("dynamic-saved.xlsx");
    assert!(lossless(&export(&model_id, &saved)));
    evict_session(&model_id);
    let sheet_xml = part(&saved, "xl/worksheets/sheet1.xml");
    assert_eq!(
        cell_xml(&sheet_xml, "C1"),
        r#"<c r="C1" cm="1"><f t="array" ref="C1:C4">_xlfn.SEQUENCE(B1)</f><v>1</v></c>"#
    );
    assert_eq!(part_bytes(&saved, "xl/metadata.xml"), metadata);

    let reopened = import(&dir.path().join("reopen"), &saved);
    apply(&reopened, vec![set_cells("Data", vec![text("B1", "1")])]);
    assert_eq!(
        shown(&reopened, &["C1", "C2", "C3", "C4"]),
        ["1", "", "", ""]
    );
    evict_session(&reopened);
}

/// A workbook that could not take the streaming import says so, and why, in
/// the model's own warnings. One that took it says nothing.
#[test]
fn an_import_names_why_it_took_the_compatibility_reader() {
    use crate::spreadsheet::ops::{CompatibilityImportReason, SpreadsheetImportWarning};
    use crate::storage::spreadsheet_model::{import_warnings_from_metadata, model_import_warnings};
    let is_fallback = |warning: &SpreadsheetImportWarning| {
        matches!(
            warning,
            SpreadsheetImportWarning::CompatibilityImport { .. }
        )
    };

    // An older GlassWork export: hidden metadata sheets, no manifest.
    let dir = tempdir().unwrap();
    let older = dir.path().join("older-export.xlsm");
    write_macro_workbook_with_hidden_sheets(&older, true);
    let model_id = import_through_compatibility(dir.path(), &older);
    let warnings = model_import_warnings(&model_id).unwrap();
    assert_eq!(
        warnings
            .iter()
            .filter(|warning| is_fallback(warning))
            .collect::<Vec<_>>(),
        [&SpreadsheetImportWarning::CompatibilityImport {
            reason: CompatibilityImportReason::GlassWorkSheetsWithoutManifest {},
        }],
        "{warnings:?}"
    );

    // The same workbook without those sheets streams, and says nothing.
    let dir = tempdir().unwrap();
    let ordinary = dir.path().join("ordinary.xlsm");
    write_macro_workbook_with_hidden_sheets(&ordinary, false);
    let model_id = import(dir.path(), &ordinary);
    let warnings = model_import_warnings(&model_id).unwrap();
    assert!(!warnings.iter().any(is_fallback), "{warnings:?}");

    // A format with no streaming reader.
    let dir = tempdir().unwrap();
    let ods = dir.path().join("data.ods");
    let mut writer = zip::ZipWriter::new(std::fs::File::create(&ods).unwrap());
    let stored =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    use std::io::Write;
    writer.start_file("mimetype", stored).unwrap();
    writer
        .write_all(b"application/vnd.oasis.opendocument.spreadsheet")
        .unwrap();
    writer.start_file("META-INF/manifest.xml", stored).unwrap();
    writer
        .write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?><manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.2"><manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.spreadsheet"/><manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/></manifest:manifest>"#,
        )
        .unwrap();
    writer.start_file("content.xml", stored).unwrap();
    writer
        .write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?><office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" office:version="1.2"><office:body><office:spreadsheet><table:table table:name="Data"><table:table-row><table:table-cell office:value-type="float" office:value="7"><text:p>7</text:p></table:table-cell></table:table-row></table:table></office:spreadsheet></office:body></office:document-content>"#,
        )
        .unwrap();
    writer.finish().unwrap();
    let imported =
        crate::artifact_import::parse_spreadsheet_workbook_model(ods.to_str().unwrap()).unwrap();
    assert_eq!(imported.sheets[0].rows, [["7"]]);
    assert_eq!(
        import_warnings_from_metadata(&imported.provenance_metadata),
        [SpreadsheetImportWarning::CompatibilityImport {
            reason: CompatibilityImportReason::FormatWithoutStreamingReader {
                format: "ods".into(),
            },
        }]
    );
    assert_eq!(
        serde_json::to_value(import_warnings_from_metadata(&imported.provenance_metadata)).unwrap(),
        json!([{"compatibilityImport": {"reason": {"formatWithoutStreamingReader": {"format": "ods"}}}}])
    );
}

/// What a workbook's provenance keeps through save, reopen, edit and save
/// again, on both importers: the source record, its link to the cell that
/// cites it (the manifest lists the cells with the sources), and the
/// citation on that cell as the one note the first save wrote. The reopened
/// model would write that same note again; the export finds it already
/// there, so the cell keeps one note and the save stays lossless.
#[test]
fn a_saved_source_comes_back_as_a_record_a_note_and_a_link() {
    let sources = |model_id: &str| {
        let result = query_model(
            model_id,
            "SELECT s.title, c.cell_ref FROM sources s
             LEFT JOIN cells c ON c.model_id = s.model_id AND c.source_id = s.id
             ORDER BY s.title, c.cell_ref",
            100,
        )
        .unwrap();
        result
            .rows
            .into_iter()
            .map(|row| {
                (
                    row[0].as_str().unwrap_or_default().to_string(),
                    row[1].as_str().unwrap_or_default().to_string(),
                )
            })
            .collect::<Vec<_>>()
    };
    let linked = [("10-K 2025".to_string(), "B2".to_string())];
    let cites_b2 = |path: &Path| {
        let notes = exported_notes(path);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert_eq!(notes[0].0, "B2", "{notes:?}");
        assert!(notes[0].2.contains("10-K 2025"), "{notes:?}");
    };

    let dir = tempdir().unwrap();
    let source = dir.path().join("provenance.xlsx");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet().set_name("Data").unwrap();
    sheet.write_string(0, 0, "Revenue").unwrap();
    sheet.write_number(1, 1, 120.0).unwrap();
    sheet.write_formula(2, 1, "=B2*2").unwrap();
    workbook.save(&source).unwrap();
    let model_id = import(dir.path(), &source);
    apply(&model_id, vec![attach_source("Data", "B2", "10-K 2025")]);
    assert_eq!(sources(&model_id), linked);
    let saved = dir.path().join("provenance-saved.xlsx");
    export(&model_id, &saved);
    evict_session(&model_id);
    cites_b2(&saved);

    for compatibility in [false, true] {
        let label = format!("compatibility={compatibility}");
        let reopen_dir = dir.path().join(format!("reopen-{compatibility}"));
        let reopened = try_import(&reopen_dir, &saved, compatibility).unwrap();
        assert_eq!(sources(&reopened), linked, "{label}: reopened");

        apply(&reopened, vec![set_cells("Data", vec![text("B2", "150")])]);
        assert_eq!(shown(&reopened, &["B2", "B3"]), ["150", "300"], "{label}");
        let resaved = reopen_dir.join("resaved.xlsx");
        let message = export(&reopened, &resaved);
        assert!(lossless(&message), "{label}: {message}");
        evict_session(&reopened);
        cites_b2(&resaved);

        let again = import(&reopen_dir.join("again"), &resaved);
        assert_eq!(sources(&again), linked, "{label}: saved a second time");
        assert_eq!(shown(&again, &["B2", "B3"]), ["150", "300"], "{label}");
        evict_session(&again);
    }
}

/// An edit rewrites the worksheets it reaches and no other: the edited
/// sheet, and the sheet whose formula reads it. A sheet nothing changed is
/// copied byte for byte (a number the first recalculation only displays
/// differently is not a change), and the message says which is which. On a
/// rewritten sheet, a cell no batch wrote or restyled keeps the style
/// number the file gave it, so the style table gains nothing.
#[test]
fn an_edit_rewrites_only_the_worksheets_it_reaches() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("source.xlsx");
    let mut workbook = Workbook::new();
    let boxed = Format::new()
        .set_bold()
        .set_border(rust_xlsxwriter::FormatBorder::Thin)
        .set_background_color("FFEEAA")
        .set_num_format("0.00");
    let edited = workbook.add_worksheet().set_name("Edited").unwrap();
    edited.write_number_with_format(0, 0, 1.5, &boxed).unwrap();
    edited.write_blank(0, 2, &boxed).unwrap();
    edited.write_number(1, 0, 2.0).unwrap();
    let reader = workbook.add_worksheet().set_name("Reader").unwrap();
    reader
        .write_formula(
            0,
            0,
            rust_xlsxwriter::Formula::new("=Edited!A2*10").set_result("20"),
        )
        .unwrap();
    let untouched = workbook.add_worksheet().set_name("Untouched").unwrap();
    untouched
        .write_string_with_format(0, 0, "kept", &boxed)
        .unwrap();
    // Imported showing the file's raw text; the first recalculation shows
    // it as 7.12. That changes what the grid displays, not the cell.
    untouched
        .write_number_with_format(1, 0, 7.123456, &boxed)
        .unwrap();
    workbook.save(&source).unwrap();

    let model = import(dir.path(), &source);
    let saved = dir.path().join("saved.xlsx");
    apply(&model, vec![set_cells("Edited", vec![text("A2", "3")])]);
    let message = export(&model, &saved);
    assert!(lossless(&message), "{message}");
    assert!(
        message.contains("2 of 3 worksheets rewritten")
            && message.contains("the other 1 is byte-identical"),
        "{message}"
    );

    let sheet = |index: usize| format!("xl/worksheets/sheet{index}.xml");
    assert_eq!(
        part_bytes(&saved, &sheet(3)),
        part_bytes(&source, &sheet(3)),
        "the untouched sheet"
    );
    assert_ne!(
        part_bytes(&saved, &sheet(1)),
        part_bytes(&source, &sheet(1))
    );
    assert!(part(&saved, &sheet(2)).contains("<v>30</v>"));

    // Untouched styled cells of the rewritten sheet, one holding a value
    // and one blank, are the file's own elements.
    let (before, after) = (part(&source, &sheet(1)), part(&saved, &sheet(1)));
    for cell in ["A1", "C1"] {
        assert_eq!(cell_xml(&after, cell), cell_xml(&before, cell), "{cell}");
    }
    assert_eq!(
        part_bytes(&saved, "xl/styles.xml"),
        part_bytes(&source, "xl/styles.xml"),
        "no style was added"
    );

    // Restyling one cell composes a style for that cell and no other.
    apply(
        &model,
        vec![SpreadsheetModelOperation::SetCellStyles {
            sheet_name: "Edited".into(),
            styles: vec![crate::spreadsheet::ops::SpreadsheetCellStyleEdit {
                cell: "C1".into(),
                italic: Some(Some(true)),
                ..Default::default()
            }],
        }],
    );
    let restyled = dir.path().join("restyled.xlsx");
    export(&model, &restyled);
    let after = part(&restyled, &sheet(1));
    assert_eq!(cell_xml(&after, "A1"), cell_xml(&before, "A1"));
    assert_ne!(cell_xml(&after, "C1"), cell_xml(&before, "C1"));
    assert_eq!(
        part_bytes(&restyled, &sheet(3)),
        part_bytes(&source, &sheet(3))
    );

    // A sheet kept whole keeps its padding, which a rebuilt one drops. With
    // no room left under the size GlassWork opens, every sheet is rebuilt,
    // so the save is never a file that cannot be reopened.
    let package = crate::storage::spreadsheet_model::model_recorded_source_package(&model)
        .unwrap()
        .unwrap();
    let full = dir.path().join("full.xlsx");
    let surgery =
        crate::spreadsheet::export_model_with_surgery(&model, Path::new(&package), &full, &|| {
            Ok(u64::MAX)
        })
        .unwrap();
    assert_eq!(
        (surgery.written_worksheets, surgery.kept_worksheets),
        (3, 0)
    );
    evict_session(&model);
}

// ── Operator grouping ──────────────────────────────────────────────

/// The engine once printed `=(A1+2)%` as `=A1+2%`. The model stores the
/// engine's print, so the wrong formula reached the saved file and, after a
/// reload, the value on screen.
#[test]
fn parentheses_that_carry_meaning_survive_edit_save_and_reload() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("grouping.xlsx");
    let mut workbook = Workbook::new();
    let data = workbook.add_worksheet().set_name("Data").unwrap();
    data.write_number(0, 0, 6.0).unwrap();
    data.write_formula(
        0,
        1,
        rust_xlsxwriter::Formula::new("=(A1+2)%").set_result("0.08"),
    )
    .unwrap();
    workbook.save(&source).unwrap();
    let model_id = import(dir.path(), &source);
    // B1 keeps its text when only its input changes.
    let mut input = text("A1", "");
    input.value = Some(json!(8));
    apply(&model_id, vec![set_cells("Data", vec![input])]);
    assert_eq!(
        projected(&model_id)["Data!B1"],
        ("0.1".to_string(), Some("=(A1+2)%".to_string()))
    );
    apply(
        &model_id,
        vec![set_cells(
            "Data",
            vec![
                formula("C1", "=(A1+2)%"),
                formula("D1", "=\"x\"&(1<>2)"),
                formula("E1", "=(1<2)=(3<4)"),
                formula("F1", "=IFERROR((-8)^0.5,42)"),
            ],
        )],
    );
    let expected = [
        ("Data!B1", "0.1", "=(A1+2)%"),
        ("Data!C1", "0.1", "=(A1+2)%"),
        ("Data!D1", "xTRUE", "=\"x\"&(1<>2)"),
        // Comparisons read left to right, so the first pair carries nothing.
        ("Data!E1", "TRUE", "=1<2=(3<4)"),
        // Nor here: a sign binds before `^`.
        ("Data!F1", "42", "=IFERROR(-8^0.5,42)"),
    ];
    let check = |cells: BTreeMap<String, (String, Option<String>)>, stage: &str| {
        for (cell, value, formula) in expected {
            assert_eq!(
                cells[cell],
                (value.to_string(), Some(formula.to_string())),
                "{cell} {stage}"
            );
        }
    };
    check(projected(&model_id), "after an edit");
    // A structural batch projects every cell again.
    apply(
        &model_id,
        vec![SpreadsheetModelOperation::AddSheet {
            name: "Notes".into(),
            index: None,
        }],
    );
    check(projected(&model_id), "after adding a sheet");
    evict_session(&model_id);
    apply(&model_id, vec![rename("Notes", "Remarks")]);
    check(projected(&model_id), "after a reload");
    let output = dir.path().join("grouping-out.xlsx");
    export(&model_id, &output);
    let xml = part(&output, "xl/worksheets/sheet1.xml");
    assert!(cell_xml(&xml, "C1").contains("<f>(A1+2)%</f>"), "{xml}");
    check(reimported(dir.path(), &output), "after save and reopen");
    evict_session(&model_id);
}
