//! The in-place export on workbooks that spell the SpreadsheetML namespace
//! with a prefix (`<x:worksheet xmlns:x="…">`, as the Open XML SDK writes
//! them) and on the same workbooks with the default namespace. Both are the
//! same document to an XML reader, so both must take the retained-package
//! path and keep what the edit did not touch.
use std::path::Path;

use quick_xml::events::Event;
use quick_xml::name::ResolveResult;
use quick_xml::NsReader;
use rust_xlsxwriter::{Format, Formula, Workbook};
use serde_json::json;

use crate::spreadsheet::operation::SpreadsheetOperationContext;
use crate::spreadsheet::ops::{
    SpreadsheetCellEdit, SpreadsheetCellStyleEdit, SpreadsheetModelOperation,
};
use crate::spreadsheet::{apply_operations, export_model_xlsx};
use crate::storage::db::init_with_connection;

const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const SHEET: &str = "xl/worksheets/sheet1.xml";
const BARE_SHEET: &str = "xl/worksheets/sheet2.xml";
const STYLES: &str = "xl/styles.xml";
const WORKBOOK: &str = "xl/workbook.xml";
/// The part a sheet added since import gets.
const NEW_SHEET: &str = "xl/worksheets/sheet3.xml";
/// The fixture's SpreadsheetML parts.
const SOURCE_PARTS: [&str; 5] = [SHEET, BARE_SHEET, STYLES, WORKBOOK, "xl/sharedStrings.xml"];
/// An extension no SpreadsheetML reader knows, in a namespace of its own.
const FOREIGN: &str = "<ext uri=\"{urn:glasswork:test}\" xmlns:keep=\"urn:glasswork:keep\">\
                       <keep:marker keep:note=\"left alone\">kept</keep:marker></ext>";

/// How a fixture spells the SpreadsheetML namespace.
#[derive(Clone, Copy, Debug)]
enum Spelling {
    /// `xmlns="…"` on every part, as Excel writes it.
    Default,
    /// `xmlns:x="…"` on the workbook, styles, shared strings and sheets.
    Prefixed,
    /// The styles part default, the worksheets prefixed.
    PrefixedSheetsOnly,
}

const SPELLINGS: [Spelling; 3] = [
    Spelling::Default,
    Spelling::Prefixed,
    Spelling::PrefixedSheetsOnly,
];

impl Spelling {
    fn prefixes(self, part: &str) -> bool {
        match self {
            Spelling::Default => false,
            Spelling::Prefixed => true,
            Spelling::PrefixedSheetsOnly => part.starts_with("xl/worksheets/"),
        }
    }

    /// An element name as this spelling writes it in `part`.
    fn name(self, part: &str, local: &str) -> String {
        if self.prefixes(part) {
            format!("x:{local}")
        } else {
            local.to_string()
        }
    }
}

/// `xml` (default namespace throughout) with the SpreadsheetML namespace
/// bound to `x` instead: every unprefixed element name gains the prefix.
/// Written apart from the exporter's own code so the fixture is not made by
/// what it tests.
fn spell_with_prefix(xml: &str) -> String {
    let declared = xml.replacen(
        &format!("xmlns=\"{MAIN}\""),
        &format!("xmlns:x=\"{MAIN}\""),
        1,
    );
    assert_ne!(declared, xml, "part does not declare the default namespace");
    let mut out = String::with_capacity(declared.len() + declared.len() / 8);
    let mut rest = declared.as_str();
    while let Some(at) = rest.find('<') {
        let after = &rest[at + 1..];
        let (slash, name) = match after.strip_prefix('/') {
            Some(name) => ("/", name),
            None => ("", after),
        };
        let name_len = name
            .find(|c: char| c.is_whitespace() || c == '>' || c == '/')
            .unwrap_or(name.len());
        let is_element = name.starts_with(|c: char| c.is_ascii_alphabetic());
        out.push_str(&rest[..at + 1]);
        out.push_str(slash);
        if is_element && !name[..name_len].contains(':') {
            out.push_str("x:");
        }
        rest = name;
    }
    out.push_str(rest);
    out
}

/// Two sheets. `Model` has styled cells, a formula over edited cells, a
/// formula over none, a merged range, column widths and a foreign extension; `Bare` has one
/// number and no `<cols>`, and is the saved active tab. The styles part
/// carries the foreign extension too. `Rate` names a `Bare` cell for the
/// whole workbook, `Local` for `Bare` alone.
fn write_fixture(path: &Path, spelling: Spelling) {
    let mut workbook = Workbook::new();
    let model = workbook.add_worksheet().set_name("Model").unwrap();
    let heading = Format::new()
        .set_bold()
        .set_font_name("Arial")
        .set_font_size(14);
    let money = Format::new()
        .set_num_format("#,##0.00")
        .set_background_color("FFFF00");
    let total = Format::new().set_italic();
    model
        .write_string_with_format(0, 0, "Revenue", &heading)
        .unwrap();
    model.write_string(1, 0, "Costs").unwrap();
    model.write_string(2, 0, "Total").unwrap();
    model
        .write_number_with_format(0, 1, 1200.5, &money)
        .unwrap();
    model.write_number(1, 1, 300).unwrap();
    model
        .write_formula_with_format(
            2,
            1,
            Formula::new("=SUM(B1:B2)").set_result("1500.5"),
            &total,
        )
        .unwrap();
    model
        .write_formula(0, 3, Formula::new("=10*2").set_result("20"))
        .unwrap();
    model
        .merge_range(4, 0, 4, 1, "Merged", &Format::new())
        .unwrap();
    model.set_column_width(0, 24).unwrap();
    model.set_column_width(1, 12).unwrap();
    let bare = workbook.add_worksheet().set_name("Bare").unwrap();
    bare.write_number(0, 0, 1).unwrap();
    bare.set_active(true);
    workbook.define_name("Rate", "=Bare!$A$1").unwrap();
    workbook.define_name("Bare!Local", "=Bare!$A$1").unwrap();
    workbook.save(path).unwrap();

    let read = |name: &str| {
        let mut archive = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
        crate::ooxml::zip_text(&mut archive, name).unwrap()
    };
    let with_foreign = |name: &str, close: &str| {
        let xml = read(name);
        assert!(xml.contains(close), "{name} has no {close}");
        xml.replacen(close, &format!("<extLst>{FOREIGN}</extLst>{close}"), 1)
    };
    let parts = [
        ("xl/workbook.xml", read("xl/workbook.xml")),
        ("xl/sharedStrings.xml", read("xl/sharedStrings.xml")),
        (STYLES, with_foreign(STYLES, "</styleSheet>")),
        (SHEET, with_foreign(SHEET, "</worksheet>")),
        (BARE_SHEET, read(BARE_SHEET)),
    ];
    assert!(
        !parts[4].1.contains("<cols"),
        "Bare must start without cols"
    );
    let replacements = parts
        .into_iter()
        .map(|(name, xml)| {
            let xml = if spelling.prefixes(name) {
                spell_with_prefix(&xml)
            } else {
                xml
            };
            (name.to_string(), xml.into_bytes())
        })
        .collect();
    crate::ooxml::rewrite_zip_with_replacements(path, path, replacements).unwrap();
}

struct Exported {
    source: std::path::PathBuf,
    output: std::path::PathBuf,
    message: String,
    spelling: Spelling,
    _dir: tempfile::TempDir,
}

/// Import the fixture, apply `operations`, export through the UI's path.
fn edit_and_export(spelling: Spelling, operations: Vec<SpreadsheetModelOperation>) -> Exported {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.xlsx");
    write_fixture(&source, spelling);
    let _ = init_with_connection(rusqlite::Connection::open_in_memory().unwrap());
    let model_id = crate::spreadsheet::import_spreadsheet_file_streaming(
        crate::spreadsheet::SpreadsheetFileImportRequest {
            model_root: &dir.path().join("models"),
            path: &source,
            project_id: None,
            session_id: None,
            title: "Namespace".into(),
        },
        &SpreadsheetOperationContext::default(),
    )
    .unwrap()
    .expect("xlsx takes the streaming import")
    .model_id;
    apply_operations(&model_id, "user", operations).unwrap();
    let output = dir.path().join("out.xlsx");
    let message = export_model_xlsx(&model_id, None, &output, false).unwrap();
    crate::spreadsheet::evict_session(&model_id);
    Exported {
        source,
        output,
        message,
        spelling,
        _dir: dir,
    }
}

impl Exported {
    fn part(&self, name: &str) -> String {
        part(&self.output, name)
    }

    fn source_part(&self, name: &str) -> String {
        part(&self.source, name)
    }

    /// The export patched the retained package: a rebuild that reopens is
    /// not a fidelity pass.
    fn assert_retained(&self) {
        self.assert_retained_in(&SOURCE_PARTS);
    }

    /// [`Self::assert_retained`] over the source parts the edit kept.
    fn assert_retained_in(&self, parts: &[&str]) {
        assert!(
            self.message.contains("n-place export") && !self.message.contains("Rebuilt"),
            "{:?}: export did not keep the original package: {}",
            self.spelling,
            self.message
        );
        for &name in parts {
            let xml = self.part(name);
            if let Some(problem) = crate::ooxml::xml_part_problem(&xml) {
                panic!("{:?}: {name} is not readable XML: {problem}", self.spelling);
            }
            assert_all_qualified(&xml, name, self.spelling);
            // The part is spelled as the source spelled it.
            assert_eq!(
                root_tag(&xml),
                root_tag(&self.source_part(name)),
                "{:?}: {name} root changed",
                self.spelling
            );
        }
    }

    /// Run `body` after `wb = openpyxl.load_workbook(output, ...)`; `None`
    /// when python3 or openpyxl is missing. A load failure panics.
    fn openpyxl(&self, load_options: &str, body: &str) -> Option<String> {
        let script = format!(
            "import openpyxl\nwb = openpyxl.load_workbook(r'''{}'''{load_options})\n{body}",
            self.output.display()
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
            "{:?}: openpyxl rejected the export: {stderr}",
            self.spelling
        );
        Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
    }
}

fn part(path: &Path, name: &str) -> String {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    crate::ooxml::zip_text(&mut archive, name).unwrap()
}

/// The root element's start tag, namespace declarations included.
fn root_tag(xml: &str) -> &str {
    let body = xml.find("?>").map_or(0, |end| end + 2);
    let start = body + xml[body..].find('<').unwrap();
    &xml[start..=start + xml[start..].find('>').unwrap()]
}

/// The local names of the part's SpreadsheetML elements, in document order.
/// Panics on an element in no namespace: that is what an exporter writing
/// `<font>` into an `<x:fonts>` produces, and readers drop it.
fn main_elements(xml: &str, part: &str, spelling: Spelling) -> Vec<String> {
    let mut reader = NsReader::from_str(xml);
    let mut names = Vec::new();
    loop {
        match reader.read_resolved_event().unwrap() {
            (_, Event::Eof) => return names,
            (namespace, Event::Start(element) | Event::Empty(element)) => {
                let local = String::from_utf8_lossy(element.local_name().as_ref()).into_owned();
                match namespace {
                    ResolveResult::Bound(bound) if bound.as_ref() == MAIN.as_bytes() => {
                        names.push(local);
                    }
                    ResolveResult::Bound(_) => {}
                    other => panic!("{spelling:?}: {part} has <{local}> in {other:?}"),
                }
            }
            _ => {}
        }
    }
}

fn assert_all_qualified(xml: &str, part: &str, spelling: Spelling) {
    main_elements(xml, part, spelling);
}

fn count(xml: &str, part: &str, spelling: Spelling, local: &str) -> usize {
    main_elements(xml, part, spelling)
        .iter()
        .filter(|name| *name == local)
        .count()
}

/// One element with its content, as written: `<name …>…</name>` or `<name …/>`.
fn element<'x>(xml: &'x str, name: &str, containing: &str) -> &'x str {
    let open = format!("<{name}");
    let close = format!("</{name}>");
    let mut from = 0;
    while let Some(found) = xml[from..].find(&open) {
        let start = from + found;
        let tag_end = start + xml[start..].find('>').unwrap();
        let named = matches!(xml.as_bytes()[start + open.len()], b' ' | b'>' | b'/');
        if named && xml[start..=tag_end].contains(containing) {
            let end = if xml.as_bytes()[tag_end - 1] == b'/' {
                tag_end + 1
            } else {
                tag_end + xml[tag_end..].find(&close).unwrap() + close.len()
            };
            return &xml[start..end];
        }
        from = tag_end;
    }
    panic!("no <{name}> containing {containing} in {xml}");
}

fn cell<'x>(exported: &Exported, sheet_xml: &'x str, reference: &str) -> &'x str {
    element(
        sheet_xml,
        &exported.spelling.name(SHEET, "c"),
        &format!("r=\"{reference}\""),
    )
}

/// The top-level children of one element, each as written.
fn children(element_xml: &str) -> Vec<String> {
    let mut reader = quick_xml::Reader::from_str(element_xml);
    let (mut depth, mut start, mut found) = (0usize, 0usize, Vec::new());
    loop {
        let at = reader.buffer_position() as usize;
        let event = reader.read_event().unwrap();
        let end = reader.buffer_position() as usize;
        match event {
            Event::Start(_) => {
                if depth == 1 {
                    start = at;
                }
                depth += 1;
            }
            Event::Empty(_) if depth == 1 => found.push(element_xml[at..end].to_string()),
            Event::End(_) => {
                depth -= 1;
                if depth == 1 {
                    found.push(element_xml[start..end].to_string());
                }
            }
            Event::Eof => return found,
            _ => {}
        }
    }
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let at = tag.find(&format!(" {name}=\""))? + name.len() + 3;
    Some(tag[at..at + tag[at..].find('"')?].to_string())
}

/// Cached value and formula checks address the worksheet's own spelling,
/// including a copied sheet generated with the default namespace.
fn assert_formula_cache(
    exported: &Exported,
    part: &str,
    reference: &str,
    formula: &str,
    value: &str,
) {
    let xml = exported.part(part);
    let tag = root_tag(&xml)
        .trim_start_matches('<')
        .split(|c: char| c.is_whitespace() || c == '>')
        .next()
        .unwrap();
    let prefix = tag.strip_suffix("worksheet").unwrap();
    let node = element(&xml, &format!("{prefix}c"), &format!("r=\"{reference}\""));
    assert!(
        node.contains(&format!("<{prefix}f>{formula}</{prefix}f>")),
        "{part}!{reference}: {node}"
    );
    assert!(
        node.contains(&format!("<{prefix}v>{value}</{prefix}v>")),
        "{part}!{reference}: {node}"
    );
}

/// What a cell's style index resolves to in the exported styles part: its
/// font, its fill and its number format code, each as written.
struct Formatting {
    font: String,
    fill: String,
    number_format: Option<String>,
}

impl Formatting {
    fn of(exported: &Exported, reference: &str) -> Self {
        Self::of_part(exported, SHEET, reference)
    }

    fn of_part(exported: &Exported, part: &str, reference: &str) -> Self {
        let spelling = exported.spelling;
        let (sheet, styles) = (exported.part(part), exported.part(STYLES));
        // A newly generated copied sheet may use the default namespace
        // even when the retained source uses a prefix. Inspect identity,
        // not the spelling the source fixture chose.
        let mut reader = NsReader::from_str(&sheet);
        let style: usize = loop {
            match reader.read_resolved_event().unwrap() {
                (ResolveResult::Bound(namespace), Event::Start(cell) | Event::Empty(cell))
                    if namespace.as_ref() == MAIN.as_bytes()
                        && cell.local_name().as_ref() == b"c" =>
                {
                    if cell
                        .try_get_attribute("r")
                        .unwrap()
                        .is_some_and(|value| value.value.as_ref() == reference.as_bytes())
                    {
                        break cell.try_get_attribute("s").unwrap().map_or(0, |value| {
                            std::str::from_utf8(value.value.as_ref())
                                .unwrap()
                                .parse()
                                .unwrap()
                        });
                    }
                }
                (_, Event::Eof) => panic!("no cell {reference} in {part}"),
                _ => {}
            }
        };
        let collection =
            |local: &str| children(element(&styles, &spelling.name(STYLES, local), ""));
        let format = &collection("cellXfs")[style];
        let index = |name: &str| -> usize {
            attribute(format, name).map_or(0, |index| index.parse().unwrap())
        };
        let number_format = collection("numFmts")
            .iter()
            .find(|entry| attribute(entry, "numFmtId") == attribute(format, "numFmtId"))
            .and_then(|entry| attribute(entry, "formatCode"))
            // OOXML's built-in percent format need not appear in numFmts.
            .or_else(|| (index("numFmtId") == 10).then(|| "0.00%".to_string()));
        Formatting {
            font: collection("fonts")[index("fontId")].clone(),
            fill: collection("fills")[index("fillId")].clone(),
            number_format,
        }
    }

    /// Whether the font holds `<local …>` under the styles part's spelling.
    fn font_has(&self, exported: &Exported, local: &str, attributes: &str) -> bool {
        let name = exported.spelling.name(STYLES, local);
        self.font.contains(&format!("<{name}{attributes}/>"))
    }
}

/// The formatting the fixture gave cells no test edits: B1's number format
/// and fill, B3's italic.
fn assert_unedited_formatting(exported: &Exported) {
    let spelling = exported.spelling;
    let money = Formatting::of(exported, "B1");
    assert_eq!(
        money.number_format.as_deref(),
        Some("#,##0.00"),
        "{spelling:?}"
    );
    assert!(
        money.fill.contains("rgb=\"FFFFFF00\""),
        "{spelling:?}: {}",
        money.fill
    );
    let total = Formatting::of(exported, "B3");
    assert_eq!(
        total.number_format, None,
        "{spelling:?}: SUM keeps authored General"
    );
    assert!(
        total.font_has(exported, "i", ""),
        "{spelling:?}: {}",
        total.font
    );
}

fn number(sheet: &str, cell: &str, value: f64) -> SpreadsheetModelOperation {
    SpreadsheetModelOperation::SetCells {
        sheet_name: sheet.into(),
        cells: vec![SpreadsheetCellEdit {
            cell_ref: cell.into(),
            value: Some(json!(value)),
            formula: None,
            cached_value_type: None,
            number_format: None,
        }],
    }
}

/// The foreign extension as `part` spells it: its SpreadsheetML wrapper
/// takes the part's prefix, the element in its own namespace never changes.
fn foreign(spelling: Spelling, part: &str) -> String {
    if spelling.prefixes(part) {
        FOREIGN
            .replace("<ext ", "<x:ext ")
            .replace("</ext>", "</x:ext>")
    } else {
        FOREIGN.to_string()
    }
}

fn foreign_survives(exported: &Exported, part: &str) {
    let foreign = foreign(exported.spelling, part);
    assert!(foreign.contains("<keep:marker keep:note=\"left alone\">kept</keep:marker>"));
    assert!(
        exported.part(part).contains(&foreign),
        "{:?}: the foreign extension in {part} changed",
        exported.spelling
    );
}

/// Every style collection is still one collection, its `count` matches its
/// items, and the items the source had lead it unchanged.
fn assert_style_collections_grew_in_place(exported: &Exported) {
    let spelling = exported.spelling;
    let (before, after) = (exported.source_part(STYLES), exported.part(STYLES));
    for (collection, item) in [
        ("numFmts", "numFmt"),
        ("fonts", "font"),
        ("fills", "fill"),
        ("borders", "border"),
        ("cellXfs", "xf"),
    ] {
        assert_eq!(
            count(&after, STYLES, spelling, collection),
            1,
            "{spelling:?}"
        );
        let name = spelling.name(STYLES, collection);
        let (was, is) = (element(&before, &name, ""), element(&after, &name, ""));
        let inner =
            |xml: &'_ str| xml[xml.find('>').unwrap() + 1..xml.rfind("</").unwrap()].to_string();
        assert!(
            inner(is).starts_with(&inner(was)),
            "{spelling:?}: {collection} lost or changed a source item"
        );
        let declared: usize = {
            let at = is.find("count=\"").unwrap() + 7;
            is[at..at + is[at..].find('"').unwrap()].parse().unwrap()
        };
        let wrapped = format!("<w xmlns=\"{MAIN}\" xmlns:x=\"{MAIN}\">{is}</w>");
        assert_eq!(
            declared,
            count(&wrapped, STYLES, spelling, item),
            "{spelling:?}: {collection} count"
        );
    }
}

/// The same edit to the same workbook writes the same parts, each spelled
/// as its source part was: the prefixed export is the default-namespace
/// export with the prefix on, byte for byte.
fn assert_same_document_under_every_spelling(operations: Vec<SpreadsheetModelOperation>) {
    assert_same_parts_under_every_spelling(operations, &SOURCE_PARTS);
}

/// [`assert_same_document_under_every_spelling`] over the source parts the
/// edit kept.
fn assert_same_parts_under_every_spelling(
    operations: Vec<SpreadsheetModelOperation>,
    parts: &[&str],
) {
    let default = edit_and_export(Spelling::Default, operations.clone());
    default.assert_retained_in(parts);
    for spelling in [Spelling::Prefixed, Spelling::PrefixedSheetsOnly] {
        let exported = edit_and_export(spelling, operations.clone());
        exported.assert_retained_in(parts);
        for &name in parts {
            let expected = if spelling.prefixes(name) {
                spell_with_prefix(&default.part(name))
            } else {
                default.part(name)
            };
            assert_eq!(exported.part(name), expected, "{spelling:?}: {name}");
        }
    }
}

#[test]
fn a_value_edit_keeps_the_package_formulas_caches_and_formatting() {
    assert_same_document_under_every_spelling(vec![number("Model", "B2", 400.0)]);
    for spelling in SPELLINGS {
        let exported = edit_and_export(spelling, vec![number("Model", "B2", 400.0)]);
        exported.assert_retained();
        let (before, after) = (exported.source_part(SHEET), exported.part(SHEET));

        assert_style_collections_grew_in_place(&exported);
        foreign_survives(&exported, STYLES);
        foreign_survives(&exported, SHEET);
        // Untouched cells resolve to the formatting they had, and the
        // columns keep their widths.
        assert_unedited_formatting(&exported);
        let heading = Formatting::of(&exported, "A1");
        for (local, attributes) in [("b", ""), ("name", " val=\"Arial\""), ("sz", " val=\"14\"")] {
            assert!(
                heading.font_has(&exported, local, attributes),
                "{spelling:?}: {}",
                heading.font
            );
        }
        let cols = spelling.name(SHEET, "cols");
        assert_eq!(
            element(&after, &cols, ""),
            element(&before, &cols, ""),
            "{spelling:?}"
        );
        assert_eq!(count(&after, SHEET, spelling, "cols"), 1, "{spelling:?}");
        assert_eq!(
            count(&after, SHEET, spelling, "sheetData"),
            1,
            "{spelling:?}"
        );

        // The formula over the edit recalculated; the one over nothing keeps
        // its cached result.
        let (f, v) = (spelling.name(SHEET, "f"), spelling.name(SHEET, "v"));
        let total = cell(&exported, &after, "B3");
        assert!(
            total.contains(&format!("<{f}>SUM(B1:B2)</{f}>")),
            "{spelling:?}: {total}"
        );
        assert!(
            total.contains(&format!("<{v}>1600.5</{v}>")),
            "{spelling:?}: {total}"
        );
        let constant = cell(&exported, &after, "D1");
        assert!(
            constant.contains(&format!("<{f}>10*2</{f}>")),
            "{spelling:?}: {constant}"
        );
        assert!(
            constant.contains(&format!("<{v}>20</{v}>")),
            "{spelling:?}: {constant}"
        );

        if let Some(seen) = exported.openpyxl(
            "",
            "ws = wb['Model']\nf = ws['A1'].font\n\
             print(ws['B2'].value, ws['B3'].value, ws['D1'].value, f.b, f.name, f.sz, \
             ws['B1'].number_format, ws['B1'].fill.fgColor.rgb, ws['B3'].font.i, \
             ws.column_dimensions['A'].width)",
        ) {
            assert_eq!(
                seen,
                format!(
                    "400 =SUM(B1:B2) =10*2 True Arial 14.0 #,##0.00 FFFFFF00 True {}",
                    source_width(&exported, "A")
                ),
                "{spelling:?}"
            );
        }
        if let Some(seen) = exported.openpyxl(
            ", data_only=True",
            "ws = wb['Model']\nprint(ws['B3'].value, ws['D1'].value)",
        ) {
            assert_eq!(seen, "1600.5 20", "{spelling:?}");
        }
    }
}

/// The width openpyxl reads for a column of the SOURCE workbook.
fn source_width(exported: &Exported, column: &str) -> String {
    let script = format!(
        "import openpyxl\nwb = openpyxl.load_workbook(r'''{}''')\n\
         print(wb['Model'].column_dimensions['{column}'].width)",
        exported.source.display()
    );
    let output = std::process::Command::new("python3")
        .arg("-c")
        .arg(&script)
        .output()
        .unwrap();
    assert!(output.status.success(), "openpyxl rejected the fixture");
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

#[test]
fn a_style_edit_appends_fonts_and_cell_formats_in_the_parts_namespace() {
    let style = |cell: &str, bold: bool| SpreadsheetCellStyleEdit {
        cell: cell.into(),
        bold: Some(Some(bold)),
        ..Default::default()
    };
    let edit = || {
        vec![SpreadsheetModelOperation::SetCellStyles {
            sheet_name: "Model".into(),
            // A2 had no style; A1's font was bold Arial 14; B1 has a number
            // format and a fill.
            styles: vec![style("A2", true), style("A1", false), style("B1", true)],
        }]
    };
    assert_same_document_under_every_spelling(edit());
    for spelling in SPELLINGS {
        let exported = edit_and_export(spelling, edit());
        exported.assert_retained();
        assert_style_collections_grew_in_place(&exported);
        foreign_survives(&exported, STYLES);
        foreign_survives(&exported, SHEET);

        // A1's composed font keeps the face and size of the font it came
        // from, without the bold; A2 and B1 gained bold; B1 kept the rest.
        assert_unedited_formatting(&exported);
        let heading = Formatting::of(&exported, "A1");
        assert!(
            heading.font_has(&exported, "name", " val=\"Arial\""),
            "{spelling:?}"
        );
        assert!(
            heading.font_has(&exported, "sz", " val=\"14\""),
            "{spelling:?}"
        );
        assert!(
            !heading.font_has(&exported, "b", ""),
            "{spelling:?}: {}",
            heading.font
        );
        for reference in ["A2", "B1"] {
            let font = Formatting::of(&exported, reference);
            assert!(
                font.font_has(&exported, "b", ""),
                "{spelling:?} {reference}: {}",
                font.font
            );
        }

        if let Some(seen) = exported.openpyxl(
            "",
            "ws = wb['Model']\n\
             a1, a2, b1, b3 = ws['A1'].font, ws['A2'].font, ws['B1'], ws['B3'].font\n\
             print(a1.b, a1.name, a1.sz, a2.b, a2.name, b1.font.b, b1.number_format, \
             b1.fill.fgColor.rgb, b3.i, b3.b)",
        ) {
            assert_eq!(
                seen, "False Arial 14.0 True Calibri True #,##0.00 FFFFFF00 True False",
                "{spelling:?}"
            );
        }
    }
}

#[test]
fn a_column_resize_patches_the_one_column_collection() {
    let edit = || {
        vec![
            SpreadsheetModelOperation::SetColumnWidth {
                sheet_name: "Model".into(),
                col: 2,
                width: 215.0,
            },
            // A sheet with no column collection gains one.
            SpreadsheetModelOperation::SetColumnWidth {
                sheet_name: "Bare".into(),
                col: 3,
                width: 145.0,
            },
        ]
    };
    assert_same_document_under_every_spelling(edit());
    for spelling in SPELLINGS {
        let exported = edit_and_export(spelling, edit());
        exported.assert_retained();
        foreign_survives(&exported, SHEET);
        assert_style_collections_grew_in_place(&exported);
        assert_unedited_formatting(&exported);

        let col = spelling.name(SHEET, "col");
        let (before, after) = (exported.source_part(SHEET), exported.part(SHEET));
        assert_eq!(count(&after, SHEET, spelling, "cols"), 1, "{spelling:?}");
        assert_eq!(count(&after, SHEET, spelling, "col"), 2, "{spelling:?}");
        // Column A is the source's element; column B took the new width.
        assert_eq!(
            element(&after, &col, "min=\"1\""),
            element(&before, &col, "min=\"1\""),
            "{spelling:?}"
        );
        let resized = element(&after, &col, "min=\"2\"");
        assert!(resized.contains("width=\"30\""), "{spelling:?}: {resized}");
        assert!(
            resized.contains("customWidth=\"1\""),
            "{spelling:?}: {resized}"
        );

        // The new collection sits directly before the sheet data.
        let bare = exported.part(BARE_SHEET);
        assert_eq!(
            count(&bare, BARE_SHEET, spelling, "cols"),
            1,
            "{spelling:?}"
        );
        let names = main_elements(&bare, BARE_SHEET, spelling);
        let at = names.iter().position(|name| name == "cols").unwrap();
        assert_eq!(names[at + 1], "col", "{spelling:?}: {names:?}");
        assert_eq!(names[at + 2], "sheetData", "{spelling:?}: {names:?}");

        if let Some(seen) = exported.openpyxl(
            "",
            "m, b = wb['Model'].column_dimensions, wb['Bare'].column_dimensions\n\
             print(m['A'].width, m['B'].width, b['C'].width, wb['Model']['A1'].font.name)",
        ) {
            assert_eq!(
                seen,
                format!("{} 30.0 20.0 Arial", source_width(&exported, "A")),
                "{spelling:?}"
            );
        }
    }
}

#[test]
fn a_write_past_the_sheets_bounds_grows_the_dimension() {
    assert_same_document_under_every_spelling(vec![number("Model", "H20", 7.0)]);
    for spelling in SPELLINGS {
        let exported = edit_and_export(spelling, vec![number("Model", "H20", 7.0)]);
        exported.assert_retained();
        foreign_survives(&exported, SHEET);
        assert_style_collections_grew_in_place(&exported);
        assert_unedited_formatting(&exported);

        let dimension = spelling.name(SHEET, "dimension");
        let (before, after) = (exported.source_part(SHEET), exported.part(SHEET));
        assert_eq!(
            element(&before, &dimension, ""),
            format!("<{dimension} ref=\"A1:D5\"/>")
        );
        assert_eq!(
            element(&after, &dimension, ""),
            format!("<{dimension} ref=\"A1:H20\"/>"),
            "{spelling:?}"
        );
        assert_eq!(
            count(&after, SHEET, spelling, "dimension"),
            1,
            "{spelling:?}"
        );
        let v = spelling.name(SHEET, "v");
        assert!(
            cell(&exported, &after, "H20").contains(&format!("<{v}>7</{v}>")),
            "{spelling:?}"
        );

        // A streaming reader trusts the dimension: it sees the outlying cell
        // only when the hint covers it.
        if let Some(seen) = exported.openpyxl(
            ", read_only=True",
            "ws = wb['Model']\nrows = list(ws.iter_rows(values_only=True))\n\
             print(ws.calculate_dimension(), len(rows), len(rows[19]), rows[19][7], rows[0][0])",
        ) {
            assert_eq!(seen, "A1:H20 20 8 7 Revenue", "{spelling:?}");
        }
    }
}

#[test]
fn the_fixture_spellings_are_what_they_claim() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fixture.xlsx");
    write_fixture(&path, Spelling::Prefixed);
    for name in [
        SHEET,
        BARE_SHEET,
        STYLES,
        "xl/workbook.xml",
        "xl/sharedStrings.xml",
    ] {
        let xml = part(&path, name);
        assert!(xml.contains(&format!("xmlns:x=\"{MAIN}\"")), "{name}");
        assert!(!xml.contains(&format!("xmlns=\"{MAIN}\"")), "{name}");
        assert!(crate::ooxml::xml_part_problem(&xml).is_none(), "{name}");
        assert_all_qualified(&xml, name, Spelling::Prefixed);
    }
    let sheet = part(&path, SHEET);
    assert!(
        sheet.contains("<x:sheetData>") && sheet.contains("<x:cols>"),
        "{sheet}"
    );
    assert!(
        sheet.contains(&foreign(Spelling::Prefixed, SHEET)),
        "{sheet}"
    );
    assert!(
        !sheet.contains("x:keep:") && !sheet.contains(FOREIGN),
        "{sheet}"
    );
    assert!(part(&path, STYLES).contains("<x:fonts count="));

    write_fixture(&path, Spelling::PrefixedSheetsOnly);
    assert!(part(&path, STYLES).contains("<fonts count="));
    assert!(part(&path, SHEET).contains("<x:sheetData>"));
}

/// A note added to a sheet wires a `<legacyDrawing>` into the worksheet
/// part: it must be an element of the part's namespace, not a bare name.
#[test]
fn a_note_added_to_a_prefixed_sheet_is_wired_in_the_sheets_namespace() {
    let note = || {
        vec![SpreadsheetModelOperation::AddComment {
            sheet: "Model".into(),
            cell: "A1".into(),
            body: "Check this".into(),
            author: None,
        }]
    };
    assert_same_document_under_every_spelling(note());
    for spelling in SPELLINGS {
        let exported = edit_and_export(spelling, note());
        exported.assert_retained();
        foreign_survives(&exported, SHEET);
        let sheet = exported.part(SHEET);
        assert_eq!(
            count(&sheet, SHEET, spelling, "legacyDrawing"),
            1,
            "{spelling:?}"
        );
        // Before the extension list, where the schema puts it.
        let names = main_elements(&sheet, SHEET, spelling);
        let at = names
            .iter()
            .position(|name| name == "legacyDrawing")
            .unwrap();
        assert_eq!(names[at + 1], "extLst", "{spelling:?}: {names:?}");
        if let Some(seen) = exported.openpyxl("", "print(wb['Model']['A1'].comment.text)") {
            assert_eq!(seen, "Check this", "{spelling:?}");
        }
    }
}

/// The workbook's `<sheet>` elements as (name, r:id), in tab order.
fn sheets(exported: &Exported) -> Vec<(String, String)> {
    let workbook = exported.part(WORKBOOK);
    let block = element(&workbook, &exported.spelling.name(WORKBOOK, "sheets"), "");
    children(block)
        .iter()
        .map(|sheet| {
            (
                attribute(sheet, "name").unwrap(),
                attribute(sheet, "r:id").unwrap(),
            )
        })
        .collect()
}

/// The defined names as (name, localSheetId, formula text), in order.
fn defined_names(exported: &Exported) -> Vec<(String, Option<String>, String)> {
    let workbook = exported.part(WORKBOOK);
    let name = exported.spelling.name(WORKBOOK, "definedName");
    assert_eq!(
        count(&workbook, WORKBOOK, exported.spelling, "definedNames"),
        1,
        "{:?}: one defined-name collection",
        exported.spelling
    );
    let block = element(&workbook, &format!("{name}s"), "");
    children(block)
        .iter()
        .map(|defined| {
            let text = &defined[defined.find('>').unwrap() + 1..defined.rfind("</").unwrap()];
            (
                attribute(defined, "name").unwrap(),
                attribute(defined, "localSheetId"),
                text.to_string(),
            )
        })
        .collect()
}

fn active_tab(exported: &Exported) -> String {
    let workbook = exported.part(WORKBOOK);
    let view = exported.spelling.name(WORKBOOK, "workbookView");
    attribute(element(&workbook, &view, ""), "activeTab").unwrap()
}

/// What an independent reader sees: tab order, the active tab, the global
/// name and the names scoped to each sheet.
const READ_WORKBOOK: &str = "print(wb.sheetnames, wb.active.title, \
    sorted((n, d.attr_text) for n, d in wb.defined_names.items()), \
    sorted((ws.title, n, d.attr_text) for ws in wb for n, d in ws.defined_names.items()))";

/// The fixture as imported: `Bare` is second, active, and scopes `Local`.
#[test]
fn the_fixture_names_and_selects_the_second_sheet() {
    for spelling in SPELLINGS {
        let exported = edit_and_export(spelling, vec![number("Model", "B2", 400.0)]);
        exported.assert_retained();
        assert_eq!(
            sheets(&exported),
            [
                ("Model".into(), "rId1".into()),
                ("Bare".into(), "rId2".into())
            ],
            "{spelling:?}"
        );
        assert_eq!(
            defined_names(&exported),
            [
                ("Local".into(), Some("1".into()), "Bare!$A$1".into()),
                ("Rate".into(), None, "Bare!$A$1".into()),
            ],
            "{spelling:?}"
        );
        assert_eq!(active_tab(&exported), "1", "{spelling:?}");
    }
}

/// A rename rewrites the workbook's sheet list and the retained formula
/// text that names the sheet.
#[test]
fn a_renamed_sheet_is_renamed_in_the_retained_workbook() {
    let rename = || {
        vec![SpreadsheetModelOperation::RenameSheet {
            old: "Bare".into(),
            new: "Plain".into(),
        }]
    };
    assert_same_document_under_every_spelling(rename());
    for spelling in SPELLINGS {
        let exported = edit_and_export(spelling, rename());
        exported.assert_retained();
        foreign_survives(&exported, SHEET);
        foreign_survives(&exported, STYLES);
        assert_unedited_formatting(&exported);
        assert_eq!(
            sheets(&exported),
            [
                ("Model".into(), "rId1".into()),
                ("Plain".into(), "rId2".into())
            ],
            "{spelling:?}"
        );
        assert_eq!(
            defined_names(&exported),
            [
                ("Local".into(), Some("1".into()), "Plain!$A$1".into()),
                ("Rate".into(), None, "Plain!$A$1".into()),
            ],
            "{spelling:?}"
        );
        assert_eq!(active_tab(&exported), "1", "{spelling:?}");
        if let Some(seen) = exported.openpyxl("", READ_WORKBOOK) {
            assert_eq!(
                seen,
                "['Model', 'Plain'] Plain [('Rate', 'Plain!$A$1')] \
                 [('Plain', 'Local', 'Plain!$A$1')]",
                "{spelling:?}"
            );
        }
    }
}

/// A tab color goes into the sheet's `<sheetPr>`, which this sheet does not
/// have until then; a second color replaces the first, and a clear removes it.
#[test]
fn a_tab_color_is_set_replaced_and_cleared_in_the_sheets_namespace() {
    let color = |color: Option<&str>| SpreadsheetModelOperation::SetSheetTabColor {
        name: "Model".into(),
        color: color.map(str::to_string),
    };
    assert_same_document_under_every_spelling(vec![color(Some("#FF0000"))]);
    assert_same_document_under_every_spelling(vec![color(Some("#FF0000")), color(None)]);
    for spelling in SPELLINGS {
        for (edits, rgb) in [
            (vec![color(Some("#FF0000"))], "FFFF0000"),
            (
                vec![color(Some("#FF0000")), color(Some("#00FF00"))],
                "FF00FF00",
            ),
        ] {
            let exported = edit_and_export(spelling, edits);
            exported.assert_retained();
            foreign_survives(&exported, SHEET);
            assert_unedited_formatting(&exported);
            // The source sheet has no `<sheetPr>` to take the color.
            let source = exported.source_part(SHEET);
            assert_eq!(
                count(&source, SHEET, spelling, "sheetPr"),
                0,
                "{spelling:?}"
            );
            let sheet = exported.part(SHEET);
            let names = main_elements(&sheet, SHEET, spelling);
            // First in the worksheet, where the schema puts it.
            assert_eq!(
                names[..3],
                ["worksheet", "sheetPr", "tabColor"],
                "{spelling:?}"
            );
            assert_eq!(count(&sheet, SHEET, spelling, "sheetPr"), 1, "{spelling:?}");
            assert_eq!(
                count(&sheet, SHEET, spelling, "tabColor"),
                1,
                "{spelling:?}"
            );
            let tab_color = spelling.name(SHEET, "tabColor");
            assert_eq!(
                element(&sheet, &tab_color, ""),
                format!("<{tab_color} rgb=\"{rgb}\"/>"),
                "{spelling:?}"
            );
            if let Some(seen) =
                exported.openpyxl("", "print(wb['Model'].sheet_properties.tabColor.rgb)")
            {
                assert_eq!(seen, rgb, "{spelling:?}");
            }
        }
        let cleared = edit_and_export(spelling, vec![color(Some("#FF0000")), color(None)]);
        cleared.assert_retained();
        assert_eq!(
            count(&cleared.part(SHEET), SHEET, spelling, "tabColor"),
            0,
            "{spelling:?}"
        );
    }
}

/// Freeze Panes set in the app reaches the saved file, and unfreezing takes
/// it out again.
#[test]
fn frozen_panes_are_saved_and_cleared_in_the_sheets_namespace() {
    let freeze = |rows, columns| SpreadsheetModelOperation::SetFreezePanes {
        sheet_name: "Model".into(),
        rows,
        columns,
    };
    assert_same_document_under_every_spelling(vec![freeze(1, 2)]);
    for spelling in SPELLINGS {
        let exported = edit_and_export(spelling, vec![freeze(1, 2)]);
        exported.assert_retained();
        foreign_survives(&exported, SHEET);
        assert_unedited_formatting(&exported);
        let sheet = exported.part(SHEET);
        assert_eq!(count(&sheet, SHEET, spelling, "pane"), 1, "{spelling:?}");
        let pane = element(&sheet, &spelling.name(SHEET, "pane"), "").to_string();
        for (name, value) in [("xSplit", "2"), ("ySplit", "1"), ("state", "frozen")] {
            assert_eq!(attribute(&pane, name).as_deref(), Some(value), "{pane}");
        }
        if let Some(seen) = exported.openpyxl("", "print(wb['Model'].freeze_panes)") {
            assert_eq!(seen, "C2", "{spelling:?}");
        }
        let cleared = edit_and_export(spelling, vec![freeze(1, 2), freeze(0, 0)]);
        cleared.assert_retained();
        assert_eq!(
            count(&cleared.part(SHEET), SHEET, spelling, "pane"),
            0,
            "{spelling:?}"
        );
    }
}

/// A sheet added ahead of the others shifts every index into the sheet
/// order: the scoped name and the saved active tab follow `Bare`.
#[test]
fn an_added_sheet_joins_the_sheet_list_and_shifts_what_indexes_it() {
    let add = || {
        vec![
            SpreadsheetModelOperation::AddSheet {
                name: "First".into(),
                index: Some(0),
            },
            number("First", "A1", 7.0),
        ]
    };
    assert_same_document_under_every_spelling(add());
    let default_new_sheet = edit_and_export(Spelling::Default, add()).part(NEW_SHEET);
    for spelling in SPELLINGS {
        let exported = edit_and_export(spelling, add());
        exported.assert_retained();
        foreign_survives(&exported, SHEET);
        assert_unedited_formatting(&exported);
        let listed = sheets(&exported);
        assert_eq!(
            listed
                .iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>(),
            ["First", "Model", "Bare"],
            "{spelling:?}"
        );
        assert_eq!(listed[1].1, "rId1", "{spelling:?}");
        assert_eq!(listed[2].1, "rId2", "{spelling:?}");
        assert_eq!(
            defined_names(&exported)[0],
            ("Local".into(), Some("2".into()), "Bare!$A$1".into()),
            "{spelling:?}"
        );
        assert_eq!(active_tab(&exported), "2", "{spelling:?}");
        // The new part is the export's own, whatever the source spells.
        let new_sheet = exported.part(NEW_SHEET);
        assert_all_qualified(&new_sheet, NEW_SHEET, spelling);
        assert_eq!(new_sheet, default_new_sheet, "{spelling:?}");
        if let Some(seen) = exported.openpyxl(
            "",
            &format!("{READ_WORKBOOK}\nprint(wb['First']['A1'].value)"),
        ) {
            assert_eq!(
                seen,
                "['First', 'Model', 'Bare'] Bare [('Rate', 'Bare!$A$1')] \
                 [('Bare', 'Local', 'Bare!$A$1')]\n7",
                "{spelling:?}"
            );
        }
    }
}

/// Deleting a sheet drops its part, its scoped name and its place in the
/// order; what named it for the whole workbook reads `#REF!`.
#[test]
fn a_deleted_sheet_leaves_the_sheet_list_and_its_scoped_name() {
    let delete = || {
        vec![SpreadsheetModelOperation::DeleteSheet {
            name: "Bare".into(),
        }]
    };
    let kept = [SHEET, STYLES, WORKBOOK, "xl/sharedStrings.xml"];
    assert_same_parts_under_every_spelling(delete(), &kept);
    for spelling in SPELLINGS {
        let exported = edit_and_export(spelling, delete());
        exported.assert_retained_in(&kept);
        foreign_survives(&exported, SHEET);
        assert_unedited_formatting(&exported);
        assert_eq!(
            sheets(&exported),
            [("Model".into(), "rId1".into())],
            "{spelling:?}"
        );
        assert_eq!(
            defined_names(&exported),
            [("Rate".into(), None, "#REF!$A$1".into())],
            "{spelling:?}"
        );
        assert_eq!(active_tab(&exported), "0", "{spelling:?}");
        let mut archive =
            zip::ZipArchive::new(std::fs::File::open(&exported.output).unwrap()).unwrap();
        assert!(
            archive.by_name(BARE_SHEET).is_err(),
            "{spelling:?}: part kept"
        );
        if let Some(seen) = exported.openpyxl("", "print(wb.sheetnames, wb.active.title)") {
            assert_eq!(seen, "['Model'] Model", "{spelling:?}");
        }
    }
}

/// Moving a sheet reorders the list; the scoped name and the active tab
/// keep pointing at the sheet, not the position.
#[test]
fn a_moved_sheet_takes_its_scoped_name_and_the_active_tab_with_it() {
    let moved = || {
        vec![SpreadsheetModelOperation::MoveSheet {
            name: "Bare".into(),
            index: 0,
        }]
    };
    assert_same_document_under_every_spelling(moved());
    for spelling in SPELLINGS {
        let exported = edit_and_export(spelling, moved());
        exported.assert_retained();
        foreign_survives(&exported, SHEET);
        assert_eq!(
            sheets(&exported),
            [
                ("Bare".into(), "rId2".into()),
                ("Model".into(), "rId1".into())
            ],
            "{spelling:?}"
        );
        assert_eq!(
            defined_names(&exported)[0],
            ("Local".into(), Some("0".into()), "Bare!$A$1".into()),
            "{spelling:?}"
        );
        assert_eq!(active_tab(&exported), "0", "{spelling:?}");
        if let Some(seen) = exported.openpyxl("", READ_WORKBOOK) {
            assert_eq!(
                seen,
                "['Bare', 'Model'] Bare [('Rate', 'Bare!$A$1')] \
                 [('Bare', 'Local', 'Bare!$A$1')]",
                "{spelling:?}"
            );
        }
    }
}

/// A copy is a new sheet with its source's cells and its source's scoped
/// names, written into the retained defined-name collection.
#[test]
fn a_copied_sheet_brings_its_scoped_name_into_the_one_collection() {
    let copy = || {
        vec![SpreadsheetModelOperation::CopySheet {
            source: "Bare".into(),
            name: "Bare copy".into(),
            index: 2,
        }]
    };
    assert_same_document_under_every_spelling(copy());
    for spelling in SPELLINGS {
        let exported = edit_and_export(spelling, copy());
        exported.assert_retained();
        foreign_survives(&exported, SHEET);
        assert_unedited_formatting(&exported);
        assert_eq!(
            sheets(&exported)
                .iter()
                .map(|(name, _)| name.clone())
                .collect::<Vec<_>>(),
            ["Model", "Bare", "Bare copy"],
            "{spelling:?}"
        );
        let names = defined_names(&exported);
        assert!(
            names.contains(&("Local".into(), Some("1".into()), "Bare!$A$1".into())),
            "{spelling:?}: {names:?}"
        );
        assert!(
            names
                .iter()
                .any(|(name, scope, _)| name == "Local" && scope.as_deref() == Some("2")),
            "{spelling:?}: {names:?}"
        );
        assert_all_qualified(&exported.part(NEW_SHEET), NEW_SHEET, spelling);
        if let Some(seen) = exported.openpyxl(
            "",
            "print(wb.sheetnames, wb['Bare copy']['A1'].value, \
             sorted(ws.title for ws in wb if 'Local' in ws.defined_names))",
        ) {
            assert_eq!(
                seen, "['Model', 'Bare', 'Bare copy'] 1 ['Bare', 'Bare copy']",
                "{spelling:?}"
            );
        }
    }
}

/// A structural edit moves what the retained tail anchors to cells: the
/// merged range follows its row under either spelling.
#[test]
fn an_inserted_row_moves_the_merged_range_and_the_formula() {
    let insert = || {
        vec![SpreadsheetModelOperation::InsertRows {
            sheet_name: "Model".into(),
            row: 2,
            count: 1,
        }]
    };
    assert_same_document_under_every_spelling(insert());
    for spelling in SPELLINGS {
        let exported = edit_and_export(spelling, insert());
        exported.assert_retained();
        foreign_survives(&exported, SHEET);
        let sheet = exported.part(SHEET);
        let merge = spelling.name(SHEET, "mergeCell");
        assert_eq!(
            count(&sheet, SHEET, spelling, "mergeCell"),
            1,
            "{spelling:?}"
        );
        assert_eq!(
            element(&sheet, &merge, ""),
            format!("<{merge} ref=\"A6:B6\"/>"),
            "{spelling:?}"
        );
        assert_formula_cache(&exported, SHEET, "B4", "SUM(B1:B3)", "1500.5");
        let moved = Formatting::of(&exported, "B4");
        assert_eq!(moved.number_format, None, "shifted SUM keeps General");
        assert!(
            moved.font_has(&exported, "i", ""),
            "shifted SUM keeps italic"
        );
        assert_eq!(
            Formatting::of(&exported, "B1").number_format.as_deref(),
            Some("#,##0.00")
        );
        let f = spelling.name(SHEET, "f");
        assert!(
            cell(&exported, &sheet, "B4").contains(&format!("<{f}>SUM(B1:B3)</{f}>")),
            "{spelling:?}"
        );
        if let Some(seen) = exported.openpyxl(
            "",
            "ws = wb['Model']\nprint([str(r) for r in ws.merged_cells.ranges], ws['A6'].value, ws['B4'].value)",
        ) {
            assert_eq!(seen, "['A6:B6'] Merged =SUM(B1:B3)", "{spelling:?}");
        }
    }
}

/// A chart added to a sheet wires a `<drawing>` into the worksheet part,
/// in the part's namespace.
#[test]
fn a_chart_added_to_a_prefixed_sheet_is_wired_in_the_sheets_namespace() {
    let chart = || {
        vec![SpreadsheetModelOperation::AddChart {
            sheet_name: "Model".into(),
            anchor_cell: "F2".into(),
            width: None,
            height: None,
            spec: serde_json::from_value(
                json!({"kind": "column", "series": [{"values": "Model!B1:B2"}]}),
            )
            .unwrap(),
            chart_id: None,
        }]
    };
    assert_same_document_under_every_spelling(chart());
    for spelling in SPELLINGS {
        let exported = edit_and_export(spelling, chart());
        exported.assert_retained();
        foreign_survives(&exported, SHEET);
        let sheet = exported.part(SHEET);
        assert_eq!(count(&sheet, SHEET, spelling, "drawing"), 1, "{spelling:?}");
        let names = main_elements(&sheet, SHEET, spelling);
        let at = names.iter().position(|name| name == "drawing").unwrap();
        assert_eq!(names[at + 1], "extLst", "{spelling:?}: {names:?}");
        if let Some(seen) = exported.openpyxl("", "print(len(wb['Model']._charts))") {
            assert_eq!(seen, "1", "{spelling:?}");
        }
    }
}

#[test]
fn explicit_formula_formats_and_general_reset_survive_a_structural_batch() {
    use crate::spreadsheet::ops::SpreadsheetNumberFormat;
    for spelling in SPELLINGS {
        for (first, last, expected) in [
            (
                SpreadsheetNumberFormat::General,
                SpreadsheetNumberFormat::Code("0.00%".into()),
                Some("0.00%"),
            ),
            (
                SpreadsheetNumberFormat::Code("0.00%".into()),
                SpreadsheetNumberFormat::General,
                None,
            ),
        ] {
            let write = |format| SpreadsheetModelOperation::SetCells {
                sheet_name: "Model".into(),
                cells: vec![SpreadsheetCellEdit {
                    cell_ref: "B3".into(),
                    value: None,
                    formula: Some("=SUM(B1:B2)".into()),
                    cached_value_type: None,
                    number_format: Some(format),
                }],
            };
            let exported = edit_and_export(
                spelling,
                vec![
                    write(first),
                    write(last),
                    SpreadsheetModelOperation::SetCell {
                        sheet: "Model".into(),
                        cell: "B1".into(),
                        value: Some(json!(2000.5)),
                        formula: None,
                    },
                    SpreadsheetModelOperation::RenameSheet {
                        old: "Bare".into(),
                        new: "Plain".into(),
                    },
                ],
            );
            exported.assert_retained();
            let total = Formatting::of(&exported, "B3");
            assert_eq!(
                total.number_format.as_deref(),
                expected,
                "explicit format/reset must win"
            );
            assert!(
                total.font_has(&exported, "i", ""),
                "format write keeps italic"
            );
            assert_formula_cache(&exported, SHEET, "B3", "SUM(B1:B2)", "2300.5");
            assert_eq!(
                Formatting::of(&exported, "B1").number_format.as_deref(),
                Some("#,##0.00")
            );
        }
    }
}

#[test]
fn a_copied_formula_sheet_keeps_authored_general_and_italic() {
    for spelling in SPELLINGS {
        let exported = edit_and_export(
            spelling,
            vec![SpreadsheetModelOperation::CopySheet {
                source: "Model".into(),
                name: "Model copy".into(),
                index: 2,
            }],
        );
        exported.assert_retained();
        for part in [SHEET, NEW_SHEET] {
            assert_formula_cache(&exported, part, "B3", "SUM(B1:B2)", "1500.5");
            let total = Formatting::of_part(&exported, part, "B3");
            assert_eq!(
                total.number_format, None,
                "{part}: copied SUM keeps General"
            );
            assert!(
                total.font_has(&exported, "i", ""),
                "{part}: copied SUM keeps italic"
            );
            assert_eq!(
                Formatting::of_part(&exported, part, "B1")
                    .number_format
                    .as_deref(),
                Some("#,##0.00")
            );
        }
    }
}

/// Retained task-owned input/output directories survive failures for diagnosis.
fn edge_numeric_fixture(bytes: &[u8], label: &str) -> std::path::PathBuf {
    let dir = tempfile::tempdir().unwrap().keep();
    let source = dir.join("source.xlsx");
    std::fs::write(&source, bytes).unwrap();
    let _ = init_with_connection(rusqlite::Connection::open_in_memory().unwrap());
    let import = |path: &Path, folder: &str| {
        crate::spreadsheet::import_spreadsheet_file_streaming(
            crate::spreadsheet::SpreadsheetFileImportRequest {
                model_root: &dir.join(folder),
                path,
                project_id: None,
                session_id: None,
                title: format!("edge {label}"),
            },
            &SpreadsheetOperationContext::default(),
        )
        .unwrap()
        .unwrap()
        .model_id
    };
    let model = import(&source, "models");
    apply_operations(
        &model,
        "user",
        vec![SpreadsheetModelOperation::SetCell {
            sheet: "Model".into(),
            cell: "B1".into(),
            value: Some(json!(10)),
            formula: None,
        }],
    )
    .unwrap();
    let output = dir.join("export.xlsx");
    let message = match export_model_xlsx(&model, None, &output, false) {
        Ok(message) => message,
        Err(error) => {
            assert!(
                !output.exists(),
                "a failed export must not leave a partial destination"
            );
            panic!(
                "{label}: real edited export failed: {error}; preserved artifacts {}",
                dir.display()
            );
        }
    };
    assert!(
        message.contains("n-place export") && !message.contains("Rebuilt"),
        "{label}: {message}"
    );
    crate::spreadsheet::xlsx_manifest::verify_exported_package(&output).unwrap();
    assert_eq!(
        std::fs::read(&source).unwrap(),
        bytes,
        "source must stay byte-identical"
    );
    let reopened = import(&output, "reopened");
    let values = crate::storage::spreadsheet_model::query_model(&reopened,
        "SELECT cell_ref, CAST(value_json AS DOUBLE) FROM cells WHERE cell_ref IN ('B1','B3') ORDER BY row_index", 10).unwrap().rows;
    assert_eq!(
        values,
        vec![
            vec![json!("B1"), json!(10.0)],
            vec![json!("B3"), json!(13.0)]
        ],
        "{label}: real numeric edit and SUM recalc"
    );
    let formula = crate::storage::spreadsheet_model::query_model(
        &reopened,
        "SELECT formula, number_format FROM cells WHERE cell_ref='B3'",
        10,
    )
    .unwrap()
    .rows;
    assert_eq!(
        formula[0][0].as_str().unwrap().trim_start_matches('='),
        "SUM(B1:B2)"
    );
    assert!(
        formula[0][1].is_null() || formula[0][1].as_str() == Some("General"),
        "SUM keeps General: {formula:?}"
    );
    let workbook = part(&output, WORKBOOK);
    let mut reader = NsReader::from_str(&workbook);
    let mut flags = Vec::new();
    loop {
        match reader.read_resolved_event().unwrap() {
            (ResolveResult::Bound(namespace), Event::Start(node) | Event::Empty(node))
                if namespace.as_ref() == MAIN.as_bytes()
                    && node.local_name().as_ref() == b"calcPr" =>
            {
                flags.push(
                    node.try_get_attribute("fullCalcOnLoad")
                        .unwrap()
                        .unwrap()
                        .value
                        .into_owned(),
                );
            }
            (_, Event::Eof) => break,
            _ => {}
        }
    }
    assert_eq!(
        flags,
        vec![b"1".to_vec()],
        "one effective calcPr with fullCalcOnLoad1"
    );
    crate::spreadsheet::evict_session(&model);
    crate::spreadsheet::evict_session(&reopened);
    eprintln!("EDGE_ARTIFACT {label}: {}", dir.display());
    dir
}

#[test]
fn edge_relationship_attribute_alias_after_real_edit() {
    edge_numeric_fixture(
        include_bytes!("../../fixtures/spreadsheet/relationship-alias/ordinary.xlsx"),
        "ordinary",
    );
    edge_numeric_fixture(
        include_bytes!("../../fixtures/spreadsheet/relationship-alias/relationship-alias.xlsx"),
        "relationship-alias",
    );
}

#[test]
fn edge_full_calc_on_load_accepts_single_quotes_and_spaces() {
    let bytes = include_bytes!("../../fixtures/spreadsheet/relationship-alias/ordinary.xlsx");
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("calc.xlsx");
    std::fs::write(&source, bytes).unwrap();
    let xml = part(&source, WORKBOOK).replace(
        "</workbook>",
        "<calcPr calcId=\"123\" fullCalcOnLoad = '0'/></workbook>",
    );
    crate::ooxml::rewrite_zip_with_replacements(
        &source,
        &source,
        std::collections::BTreeMap::from([(WORKBOOK.into(), xml.into_bytes())]),
    )
    .unwrap();
    edge_numeric_fixture(&std::fs::read(&source).unwrap(), "single-quoted-calc");
}

#[test]
fn edge_missing_calc_pr_precedes_schema_successors_after_real_edit() {
    let bytes = include_bytes!("../../fixtures/spreadsheet/relationship-alias/ordinary.xlsx");
    let extension = r#"<extLst><ext uri="urn:glasswork:synthetic"><probe:payload xmlns:probe="urn:glasswork:probe" marker="preserve-me"/></ext></extLst>"#;
    for (label, preceding) in [
        ("trailing-extension", ""),
        ("ole-and-extension", "<oleSize ref=\"A1:B3\"/>"),
    ] {
        let fixture = tempfile::tempdir().unwrap();
        let source = fixture.path().join("source.xlsx");
        std::fs::write(&source, bytes).unwrap();
        let original = part(&source, WORKBOOK);
        assert!(!original.contains("calcPr"));
        let xml = original.replace("</workbook>", &format!("{preceding}{extension}</workbook>"));
        crate::ooxml::rewrite_zip_with_replacements(
            &source,
            &source,
            std::collections::BTreeMap::from([(WORKBOOK.into(), xml.into_bytes())]),
        )
        .unwrap();
        let artifact = edge_numeric_fixture(&std::fs::read(&source).unwrap(), label);
        let exported = part(&artifact.join("export.xlsx"), WORKBOOK);
        assert!(
            exported.contains(extension),
            "extension payload and namespaces preserved"
        );
        let calc = exported.find("<calcPr").unwrap();
        assert!(
            calc < exported.find("<extLst").unwrap(),
            "calcPr must precede extLst: {exported}"
        );
        if !preceding.is_empty() {
            assert!(exported.contains(preceding), "oleSize unchanged");
            assert!(
                calc < exported.find("<oleSize").unwrap(),
                "calcPr must precede oleSize: {exported}"
            );
        }
    }
}
