//! Import → edit → XLSX export on packages that spell their namespaces in
//! every way XML allows: wiring parts with a prefix, a workbook typed by a
//! `<Default>`, a prefix declared only on the element the export rewrites,
//! a prefix rebound below the root, and default and prefixed names mixed in
//! one part. Each must take the retained-package path and come out as the
//! same document as its default-namespace control, compared by expanded
//! name (not by spelling) and through an independent reader.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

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
const TYPES: &str = "http://schemas.openxmlformats.org/package/2006/content-types";
const RELATIONSHIPS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const OTHER: &str = "urn:glasswork:other";
const WORKBOOK_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml";
const CONTENT_TYPES: &str = "[Content_Types].xml";
const ROOT_RELS: &str = "_rels/.rels";
const WORKBOOK: &str = "xl/workbook.xml";
const WORKBOOK_RELS: &str = "xl/_rels/workbook.xml.rels";
const SHEET: &str = "xl/worksheets/sheet1.xml";
const BARE_SHEET: &str = "xl/worksheets/sheet2.xml";
const STYLES: &str = "xl/styles.xml";
const STRINGS: &str = "xl/sharedStrings.xml";
const MANIFEST: &str = "customXml/glassworkSpreadsheetManifest.xml";
const SPREADSHEET_PARTS: [&str; 5] = [SHEET, BARE_SHEET, STYLES, STRINGS, WORKBOOK];
const WIRING_PARTS: [&str; 3] = [CONTENT_TYPES, ROOT_RELS, WORKBOOK_RELS];
/// An extension no reader knows, in a namespace of its own.
const SENTINEL: &str = "<extLst><ext uri=\"{urn:glasswork:test}\" \
                        xmlns:keep=\"urn:glasswork:keep\"><keep:marker keep:note=\"left alone\">\
                        kept</keep:marker></ext></extLst>";

// ── Package plumbing ───────────────────────────────────────────────

fn part(path: &Path, name: &str) -> String {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    crate::ooxml::zip_text(&mut archive, name).unwrap()
}

fn has_part(path: &Path, name: &str) -> bool {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    let found = archive.by_name(name).is_ok();
    found
}

fn xml_part_names(path: &Path) -> Vec<String> {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    crate::ooxml::zip_names(&mut archive)
        .unwrap()
        .into_iter()
        .filter(|name| name.ends_with(".xml") || name.ends_with(".rels"))
        .collect()
}

/// Rewrite the package's XML parts: `edit` returns the new text of a part,
/// or `None` to leave it.
fn rewrite(path: &Path, edit: impl Fn(&str, &str) -> Option<String>) {
    let replacements: BTreeMap<String, Vec<u8>> = xml_part_names(path)
        .into_iter()
        .filter_map(|name| {
            let edited = edit(&name, &part(path, &name))?;
            Some((name, edited.into_bytes()))
        })
        .collect();
    crate::ooxml::rewrite_zip_with_replacements(path, path, replacements).unwrap();
}

fn add_part(path: &Path, name: &str, text: &str) {
    let replacements = BTreeMap::from([(name.to_string(), text.as_bytes().to_vec())]);
    crate::ooxml::rewrite_zip_with_replacements(path, path, replacements).unwrap();
}

// ── Spelling a part another way ────────────────────────────────────
// Written apart from the exporter's own code, with string edits, so a
// fixture is not made by what it tests.

/// `xml` with `prefix:` on every unprefixed element name `pick` accepts.
fn prefix_names(xml: &str, prefix: &str, pick: impl Fn(&str) -> bool) -> String {
    let mut out = String::with_capacity(xml.len() + xml.len() / 8);
    let mut rest = xml;
    while let Some(at) = rest.find('<') {
        let after = &rest[at + 1..];
        let (slash, name) = match after.strip_prefix('/') {
            Some(name) => ("/", name),
            None => ("", after),
        };
        let name_len = name
            .find(|c: char| c.is_whitespace() || c == '>' || c == '/')
            .unwrap_or(name.len());
        let local = &name[..name_len];
        out.push_str(&rest[..at + 1]);
        out.push_str(slash);
        if local.starts_with(|c: char| c.is_ascii_alphabetic())
            && !local.contains(':')
            && pick(local)
        {
            out.push_str(prefix);
            out.push(':');
        }
        rest = name;
    }
    out.push_str(rest);
    out
}

/// The whole part under `prefix`: its default-namespace declaration becomes
/// the prefix's.
fn spell(xml: &str, namespace: &str, prefix: &str) -> String {
    let declared = xml.replacen(
        &format!("xmlns=\"{namespace}\""),
        &format!("xmlns:{prefix}=\"{namespace}\""),
        1,
    );
    assert_ne!(
        declared, xml,
        "part does not declare {namespace} by default"
    );
    prefix_names(&declared, prefix, |_| true)
}

/// The span of each `<local …>…</local>` (or `<local …/>`) in `xml`.
fn element_spans(xml: &str, local: &str) -> Vec<std::ops::Range<usize>> {
    let (open, close) = (format!("<{local}"), format!("</{local}>"));
    let mut spans = Vec::new();
    let mut from = 0;
    while let Some(found) = xml[from..].find(&open) {
        let start = from + found;
        let named = matches!(xml.as_bytes()[start + open.len()], b' ' | b'>' | b'/');
        let tag_end = start + xml[start..].find('>').unwrap();
        if !named {
            from = tag_end;
            continue;
        }
        let end = if xml.as_bytes()[tag_end - 1] == b'/' {
            tag_end + 1
        } else {
            tag_end + xml[tag_end..].find(&close).unwrap() + close.len()
        };
        spans.push(start..end);
        from = end;
    }
    spans
}

/// Every `<local>` element respelled under `prefix`, each declaring the
/// prefix on itself: nothing above it binds the prefix to `namespace`.
fn respell_each(xml: &str, local: &str, prefix: &str, namespace: &str) -> String {
    let mut out = String::with_capacity(xml.len() + xml.len() / 4);
    let mut cursor = 0;
    for span in element_spans(xml, local) {
        out.push_str(&xml[cursor..span.start]);
        let respelled = prefix_names(&xml[span.clone()], prefix, |_| true);
        let name_end = 1 + prefix.len() + 1 + local.len();
        out.push_str(&respelled[..name_end]);
        out.push_str(&format!(" xmlns:{prefix}=\"{namespace}\""));
        out.push_str(&respelled[name_end..]);
        cursor = span.end;
    }
    out.push_str(&xml[cursor..]);
    out
}

/// One more namespace declaration on the part's root.
fn declare_on_root(xml: &str, declaration: &str) -> String {
    let default = format!("xmlns=\"{MAIN}\"");
    assert!(xml.contains(&default));
    xml.replacen(&default, &format!("{default} {declaration}"), 1)
}

/// How a fixture spells its parts.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Shape {
    /// As Excel writes it: every namespace the default of its part.
    Control,
    /// Content types and every relationships part under a prefix.
    WiringPrefixed,
    /// The workbook typed by `<Default Extension="xml">`, no `<Override>`.
    WorkbookTypedByDefault,
    /// Both of the above.
    WiringPrefixedTypedByDefault,
    /// `sheetData`, `cols`, each `font` and each `xf` under a prefix that
    /// only the element itself declares.
    WrapperDeclared,
    /// The roots bind `x` to another namespace; `sheetData`, `cols`,
    /// `fonts` and `cellXfs` rebind it to SpreadsheetML for themselves.
    Rebound,
    /// Default and prefixed SpreadsheetML names side by side in each part.
    Mixed,
    /// Worksheets and styles under a prefix, wiring under prefixes: the
    /// shape of the workbook this was reported on.
    Reported,
}

const SHAPES: [Shape; 7] = [
    Shape::WiringPrefixed,
    Shape::WorkbookTypedByDefault,
    Shape::WiringPrefixedTypedByDefault,
    Shape::WrapperDeclared,
    Shape::Rebound,
    Shape::Mixed,
    Shape::Reported,
];

fn is_relationships(name: &str) -> bool {
    name.ends_with(".rels")
}

fn typed_by_default(content_types: &str) -> String {
    let workbook = format!("<Override PartName=\"/{WORKBOOK}\" ContentType=\"{WORKBOOK_TYPE}\"/>");
    let xml_default = "<Default Extension=\"xml\" ContentType=\"application/xml\"/>";
    assert!(content_types.contains(&workbook) && content_types.contains(xml_default));
    content_types.replace(&workbook, "").replace(
        xml_default,
        &format!("<Default Extension=\"xml\" ContentType=\"{WORKBOOK_TYPE}\"/>"),
    )
}

fn shape_part(shape: Shape, name: &str, xml: &str) -> Option<String> {
    let worksheet = name.starts_with("xl/worksheets/") && !is_relationships(name);
    let wiring_prefixed = |name: &str, xml: &str| {
        if name == CONTENT_TYPES {
            Some(spell(xml, TYPES, "ct"))
        } else if is_relationships(name) {
            Some(spell(xml, RELATIONSHIPS, "rel"))
        } else {
            None
        }
    };
    match shape {
        Shape::Control => None,
        Shape::WiringPrefixed => wiring_prefixed(name, xml),
        Shape::WorkbookTypedByDefault => (name == CONTENT_TYPES).then(|| typed_by_default(xml)),
        Shape::WiringPrefixedTypedByDefault if name == CONTENT_TYPES => {
            Some(spell(&typed_by_default(xml), TYPES, "ct"))
        }
        Shape::WiringPrefixedTypedByDefault => wiring_prefixed(name, xml),
        Shape::WrapperDeclared if worksheet => Some(respell_each(
            &respell_each(xml, "sheetData", "d", MAIN),
            "cols",
            "d",
            MAIN,
        )),
        Shape::WrapperDeclared if name == STYLES => Some(respell_each(
            &respell_each(xml, "font", "q", MAIN),
            "xf",
            "q",
            MAIN,
        )),
        Shape::WrapperDeclared => None,
        Shape::Rebound if worksheet => Some(respell_each(
            &respell_each(
                &declare_on_root(xml, &format!("xmlns:x=\"{OTHER}\"")),
                "sheetData",
                "x",
                MAIN,
            ),
            "cols",
            "x",
            MAIN,
        )),
        Shape::Rebound if name == STYLES => Some(respell_each(
            &respell_each(
                &declare_on_root(xml, &format!("xmlns:x=\"{OTHER}\"")),
                "fonts",
                "x",
                MAIN,
            ),
            "cellXfs",
            "x",
            MAIN,
        )),
        Shape::Rebound => None,
        // Names of even length take the prefix; the rest stay default.
        Shape::Mixed if worksheet || name == STYLES || name == STRINGS => Some(prefix_names(
            &declare_on_root(xml, &format!("xmlns:x=\"{MAIN}\"")),
            "x",
            |local| local.len() % 2 == 0,
        )),
        Shape::Mixed => None,
        Shape::Reported if worksheet || name == STYLES => Some(spell(xml, MAIN, "x")),
        Shape::Reported => wiring_prefixed(name, xml),
    }
}

// ── The fixture ────────────────────────────────────────────────────

/// Two sheets. `Model` has styled cells, strings, formulas with cached
/// results, a custom number format and column widths; `Bare` has one
/// number. The shared strings hold a rich-text item and an extension; the
/// styles and the first sheet hold an extension too.
fn write_base(path: &Path) {
    let mut workbook = Workbook::new();
    let model = workbook.add_worksheet().set_name("Model").unwrap();
    let heading = Format::new()
        .set_bold()
        .set_font_name("Carlito")
        .set_font_size(14);
    let money = Format::new()
        .set_num_format("#,##0.00")
        .set_background_color("FFFF00");
    let multiple = Format::new().set_num_format("0.00\"x\"").set_italic();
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
            &money,
        )
        .unwrap();
    model
        .write_formula_with_format(0, 3, Formula::new("=10*2").set_result("20"), &multiple)
        .unwrap();
    model.set_column_width(0, 24).unwrap();
    model.set_column_width(1, 12).unwrap();
    model.set_column_width(3, 9).unwrap();
    let bare = workbook.add_worksheet().set_name("Bare").unwrap();
    bare.write_number(0, 0, 1).unwrap();
    workbook.save(path).unwrap();

    rewrite(path, |name, xml| match name {
        // "Costs" becomes two runs; the table gains an extension.
        STRINGS => {
            let plain = "<si><t>Costs</t></si>";
            assert!(xml.contains(plain), "{xml}");
            Some(
                xml.replace(
                    plain,
                    "<si><r><rPr><b/></rPr><t>Co</t></r><r><t>sts</t></r></si>",
                )
                .replace("</sst>", &format!("{SENTINEL}</sst>")),
            )
        }
        STYLES => Some(xml.replace("</styleSheet>", &format!("{SENTINEL}</styleSheet>"))),
        SHEET => Some(xml.replace("</worksheet>", &format!("{SENTINEL}</worksheet>"))),
        _ => None,
    });
}

fn write_fixture(path: &Path, shape: Shape) {
    write_base(path);
    rewrite(path, |name, xml| shape_part(shape, name, xml));
}

// ── Import, edit, export ───────────────────────────────────────────

struct Exported {
    source: PathBuf,
    output: PathBuf,
    result: Result<String, String>,
    label: String,
    _dir: tempfile::TempDir,
}

fn import(path: &Path, models: &Path) -> String {
    let _ = init_with_connection(rusqlite::Connection::open_in_memory().unwrap());
    crate::spreadsheet::import_spreadsheet_file_streaming(
        crate::spreadsheet::SpreadsheetFileImportRequest {
            model_root: models,
            path,
            project_id: None,
            session_id: None,
            title: "Package".into(),
        },
        &SpreadsheetOperationContext::default(),
    )
    .unwrap()
    .expect("xlsx takes the streaming import")
    .model_id
}

/// Import `source`, apply `operations`, export to `output` through the
/// UI's path.
fn edit_and_export_to(
    source: &Path,
    output: &Path,
    models: &Path,
    operations: Vec<SpreadsheetModelOperation>,
) -> Result<String, String> {
    let model_id = import(source, models);
    apply_operations(&model_id, "user", operations).unwrap();
    let result = export_model_xlsx(&model_id, None, output, false);
    crate::spreadsheet::evict_session(&model_id);
    result
}

fn export_fixture(
    label: &str,
    write: impl FnOnce(&Path),
    operations: Vec<SpreadsheetModelOperation>,
) -> Exported {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.xlsx");
    write(&source);
    let output = dir.path().join("out").join("exported.xlsx");
    std::fs::create_dir_all(output.parent().unwrap()).unwrap();
    let result = edit_and_export_to(&source, &output, &dir.path().join("models"), operations);
    Exported {
        source,
        output,
        result,
        label: label.to_string(),
        _dir: dir,
    }
}

fn export_shape(shape: Shape, operations: Vec<SpreadsheetModelOperation>) -> Exported {
    export_fixture(
        &format!("{shape:?}"),
        |path| write_fixture(path, shape),
        operations,
    )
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
        let message = self
            .result
            .as_ref()
            .unwrap_or_else(|error| panic!("{}: export failed: {error}", self.label));
        assert!(
            message.contains("n-place export") && !message.contains("Rebuilt"),
            "{}: export did not keep the original package: {message}",
            self.label
        );
        for name in xml_part_names(&self.output) {
            if let Some(problem) = crate::ooxml::xml_part_problem(&self.part(&name)) {
                panic!("{}: {name} is not readable XML: {problem}", self.label);
            }
        }
    }

    /// Run `body` after `wb = openpyxl.load_workbook(path, ...)`; `None`
    /// when python3 or openpyxl is missing. A load failure panics.
    fn openpyxl(&self, load_options: &str, body: &str) -> Option<String> {
        openpyxl(&self.output, load_options, body, &self.label)
    }
}

fn openpyxl(path: &Path, load_options: &str, body: &str, label: &str) -> Option<String> {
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
        "{label}: openpyxl rejected {}: {stderr}",
        path.display()
    );
    Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Everything an independent reader makes of the workbook: per sheet its
/// state, dimension and column widths, and per cell its value, number
/// format, font, fill and alignment.
const DESCRIBE: &str = r#"
def rgb(color):
    return color.rgb if color is not None and color.type == 'rgb' else None
for ws in wb:
    widths = sorted((k, round(v.width, 4)) for k, v in ws.column_dimensions.items() if v.width)
    print(ws.title, ws.sheet_state, ws.dimensions, widths)
    for row in ws.iter_rows():
        for c in row:
            if c.value is None and not c.has_style:
                continue
            print(' ', c.coordinate, repr(c.value), c.number_format, c.font.name, c.font.sz,
                  c.font.b, c.font.i, rgb(c.font.color), c.fill.fill_type, rgb(c.fill.fgColor),
                  c.alignment.horizontal)
"#;

// ── Comparing by expanded name ─────────────────────────────────────

/// The part as a reader that resolves namespaces sees it: each element and
/// attribute by `{namespace}local`, text as written, each element's end as
/// `/`, namespace declarations left out. Two spellings of one document give the same list.
fn expanded(xml: &str) -> Vec<String> {
    let mut reader = NsReader::from_str(xml.strip_prefix('\u{FEFF}').unwrap_or(xml));
    let name = |resolved: &ResolveResult, local: &[u8]| {
        let local = String::from_utf8_lossy(local);
        match resolved {
            ResolveResult::Bound(bound) => {
                format!("{{{}}}{local}", String::from_utf8_lossy(bound.as_ref()))
            }
            ResolveResult::Unbound => local.into_owned(),
            ResolveResult::Unknown(prefix) => {
                panic!("undeclared prefix {}", String::from_utf8_lossy(prefix))
            }
        }
    };
    let mut seen = Vec::new();
    loop {
        match reader.read_resolved_event().unwrap() {
            (_, Event::Eof) => return seen,
            (resolved, event @ (Event::Start(_) | Event::Empty(_))) => {
                let (element, empty) = match &event {
                    Event::Start(element) => (element, false),
                    Event::Empty(element) => (element, true),
                    _ => unreachable!("the arm admits only start and empty tags"),
                };
                let mut line = format!("<{}", name(&resolved, element.local_name().as_ref()));
                for attribute in element.attributes() {
                    let attribute = attribute.unwrap();
                    let key = attribute.key.as_ref();
                    if key == b"xmlns" || key.starts_with(b"xmlns:") {
                        continue;
                    }
                    let (resolved, local) = reader.resolver().resolve_attribute(attribute.key);
                    line.push_str(&format!(
                        " {}={:?}",
                        name(&resolved, local.as_ref()),
                        String::from_utf8_lossy(&attribute.value)
                    ));
                }
                seen.push(line);
                // `<a/>` and `<a></a>` are one element.
                if empty {
                    seen.push("/".to_string());
                }
            }
            (_, Event::End(_)) => seen.push("/".to_string()),
            (_, Event::Text(text)) => {
                let text = String::from_utf8_lossy(text.as_ref()).into_owned();
                if !text.trim().is_empty() {
                    seen.push(text);
                }
            }
            _ => {}
        }
    }
}

/// The items of the root's `collection` in an [`expanded`] part: each
/// SpreadsheetML child with what it holds. A child of another namespace is
/// not an item.
fn items(lines: &[String], collection: &str) -> Vec<Vec<String>> {
    let open = format!("<{{{MAIN}}}{collection}");
    let start = lines
        .iter()
        .position(|line| line.starts_with(&open))
        .unwrap_or_else(|| panic!("no {collection}"));
    let mut found: Vec<Vec<String>> = Vec::new();
    let (mut depth, mut own) = (0usize, false);
    for line in &lines[start..] {
        let closes = line == "/";
        if closes {
            depth -= 1;
            if depth == 0 {
                break;
            }
        }
        if depth == 1 && !closes && line.starts_with('<') {
            own = line.starts_with(&format!("<{{{MAIN}}}"));
            if own {
                found.push(Vec::new());
            }
        }
        if depth >= 1 && own {
            found.last_mut().unwrap().push(line.clone());
        }
        if !closes && line.starts_with('<') {
            depth += 1;
        }
    }
    found
}

fn assert_same_expanded(actual: &Exported, control: &Exported, parts: &[&str]) {
    for name in parts {
        let (actual_part, control_part) =
            (expanded(&actual.part(name)), expanded(&control.part(name)));
        if let Some(at) = (0..actual_part.len().max(control_part.len()))
            .find(|&at| actual_part.get(at) != control_part.get(at))
        {
            panic!(
                "{}: {name} is not the control's document at node {at}: {:?} != {:?}\n{}",
                actual.label,
                actual_part.get(at),
                control_part.get(at),
                actual.part(name)
            );
        }
    }
}

/// How often an expanded element with this line prefix appears.
fn count_expanded(xml: &str, starts_with: &str) -> usize {
    expanded(xml)
        .iter()
        .filter(|line| line.starts_with(starts_with))
        .count()
}

// ── Edits ──────────────────────────────────────────────────────────

fn value(sheet: &str, cell: &str, value: serde_json::Value) -> SpreadsheetModelOperation {
    SpreadsheetModelOperation::SetCells {
        sheet_name: sheet.into(),
        cells: vec![SpreadsheetCellEdit {
            cell_ref: cell.into(),
            value: Some(value),
            formula: None,
            cached_value_type: None,
            number_format: None,
        }],
    }
}

/// A value edit, a style edit over styled and unstyled cells, a column
/// resize, a write past the sheet's bounds and a new string.
fn every_edit() -> Vec<SpreadsheetModelOperation> {
    let bold = |cell: &str, bold: bool| SpreadsheetCellStyleEdit {
        cell: cell.into(),
        bold: Some(Some(bold)),
        ..Default::default()
    };
    vec![
        value("Model", "B2", json!(400.0)),
        SpreadsheetModelOperation::SetCellStyles {
            sheet_name: "Model".into(),
            styles: vec![
                bold("A1", false),
                bold("A2", true),
                bold("B1", true),
                SpreadsheetCellStyleEdit {
                    cell: "D1".into(),
                    font_color: Some(Some("#112233".into())),
                    ..Default::default()
                },
            ],
        },
        SpreadsheetModelOperation::SetColumnWidth {
            sheet_name: "Model".into(),
            col: 2,
            width: 215.0,
        },
        value("Model", "H20", json!(7.0)),
        value("Model", "A7", json!("Fresh")),
    ]
}

// ── Package wiring ─────────────────────────────────────────────────

fn manifest_registrations(exported: &Exported) -> (usize, usize) {
    (
        count_expanded(
            &exported.part(CONTENT_TYPES),
            &format!("<{{{TYPES}}}Override PartName=\"/{MANIFEST}\""),
        ),
        expanded(&exported.part(ROOT_RELS))
            .iter()
            .filter(|line| line.contains(&format!("Target=\"{MANIFEST}\"")))
            .count(),
    )
}

/// The reported failure: a numeric edit, no formatting touched, on a
/// package whose content types and root relationships carry a prefix. The
/// export must keep the package, keep every registration it found, add the
/// manifest's once, and reopen in an independent reader.
#[test]
fn a_numeric_edit_keeps_the_packages_wiring_under_every_spelling() {
    let edit = || vec![value("Model", "B2", json!(400.0))];
    let control = export_shape(Shape::Control, edit());
    control.assert_retained();
    for shape in [
        Shape::Control,
        Shape::WiringPrefixed,
        Shape::WorkbookTypedByDefault,
        Shape::WiringPrefixedTypedByDefault,
        Shape::Reported,
    ] {
        let exported = export_shape(shape, edit());
        exported.assert_retained();
        assert_eq!(manifest_registrations(&exported), (1, 1), "{shape:?}");
        assert!(has_part(&exported.output, MANIFEST), "{shape:?}");
        for name in WIRING_PARTS {
            let (mut before, after) = (exported.source_part(name), exported.part(name));
            // The specialized XML default is expressed as a workbook override.
            // All unrelated entries retain their order and spelling.
            if name == CONTENT_TYPES
                && matches!(
                    shape,
                    Shape::WorkbookTypedByDefault | Shape::WiringPrefixedTypedByDefault
                )
            {
                let prefix = if shape == Shape::WiringPrefixedTypedByDefault {
                    "ct:"
                } else {
                    ""
                };
                before = before.replace(
                    &format!(r#"<{prefix}Default Extension="xml" ContentType="{WORKBOOK_TYPE}"/>"#),
                    &format!(r#"<{prefix}Default Extension="xml" ContentType="application/xml"/><{prefix}Override PartName="/{WORKBOOK}" ContentType="{WORKBOOK_TYPE}"/>"#),
                );
            }
            let close = after.rfind("</").unwrap();
            let open_len = before.rfind("</").unwrap();
            assert_eq!(
                &after[..open_len],
                &before[..open_len],
                "{shape:?}: {name} lost or rewrote an entry"
            );
            assert_eq!(&after[close..], &before[open_len..], "{shape:?}: {name}");
            if name == WORKBOOK_RELS {
                assert_eq!(after, before, "{shape:?}: {name} changed");
            }
        }
        let types = exported.part(CONTENT_TYPES);
        let typed =
            format!(r#"<{{{TYPES}}}Override PartName="/{WORKBOOK}" ContentType="{WORKBOOK_TYPE}""#);
        assert_eq!(count_expanded(&types, &typed), 1, "{shape:?}: {types}");
        assert_eq!(
            expanded(&exported.part(ROOT_RELS))
                .iter()
                .filter(|line| line.contains("relationships/officeDocument\"")
                    && line.contains(&format!("Target=\"{WORKBOOK}\"")))
                .count(),
            1,
            "{shape:?}"
        );
        assert_same_expanded(&exported, &control, &SPREADSHEET_PARTS);
        // No string was added and no cell restyled: both parts are the
        // source's, byte for byte.
        for name in [STRINGS, STYLES] {
            assert_eq!(exported.part(name), exported.source_part(name), "{shape:?}");
        }
        if let Some(seen) = exported.openpyxl(
            "",
            "ws = wb['Model']\nprint(wb.sheetnames, ws['B2'].value, ws['B3'].value, ws['A2'].value)",
        ) {
            assert_eq!(seen, "['Model', 'Bare'] 400 =SUM(B1:B2) Costs", "{shape:?}");
        }
    }
}

/// Exporting an export: the manifest is found where the first export put
/// it, under the wiring part's own spelling, and is not registered twice.
#[test]
fn a_repeat_export_registers_the_manifest_once() {
    for shape in [
        Shape::Control,
        Shape::WiringPrefixed,
        Shape::WiringPrefixedTypedByDefault,
    ] {
        let first = export_shape(shape, vec![value("Model", "B2", json!(400.0))]);
        first.assert_retained();
        let again = export_fixture(
            &format!("{shape:?} again"),
            |path| {
                std::fs::copy(&first.output, path).unwrap();
            },
            vec![value("Model", "B2", json!(500.0))],
        );
        again.assert_retained();
        assert_eq!(manifest_registrations(&again), (1, 1), "{shape:?}");
        for name in WIRING_PARTS {
            assert_eq!(
                expanded(&again.part(name)),
                expanded(&first.part(name)),
                "{shape:?}: {name} changed on the second export"
            );
        }
        if let Some(seen) = again.openpyxl("", "print(wb['Model']['B2'].value)") {
            assert_eq!(seen, "500", "{shape:?}");
        }
    }
}

/// A stale calc chain goes, and its two registrations go with it under
/// either spelling; every other registration stays as written.
#[test]
fn the_calc_chain_and_its_registrations_are_removed_and_nothing_else() {
    for shape in [Shape::Control, Shape::WiringPrefixed] {
        let (ct, rel) = match shape {
            Shape::Control => ("", ""),
            _ => ("ct:", "rel:"),
        };
        let override_entry = format!(
            "<{ct}Override PartName=\"/xl/calcChain.xml\" ContentType=\"application/vnd.\
             openxmlformats-officedocument.spreadsheetml.calcChain+xml\"/>"
        );
        let relationship = format!(
            "<{rel}Relationship Id=\"rId99\" Type=\"http://schemas.openxmlformats.org/\
             officeDocument/2006/relationships/calcChain\" Target=\"calcChain.xml\"/>"
        );
        let exported = export_fixture(
            &format!("{shape:?} with a calc chain"),
            |path| {
                write_fixture(path, shape);
                add_part(
                    path,
                    "xl/calcChain.xml",
                    &format!("<calcChain xmlns=\"{MAIN}\"><c r=\"B3\" i=\"1\"/></calcChain>"),
                );
                // Ahead of the other entries, so removing it is not the
                // same as truncating the part.
                rewrite(path, |name, xml| {
                    let first_entry = |entry: &str| {
                        let root_end = xml
                            .find(&format!("<{ct}Types"))
                            .or_else(|| xml.find(&format!("<{rel}Relationships")))?;
                        let at = root_end + xml[root_end..].find('>')? + 1;
                        Some(format!("{}{entry}{}", &xml[..at], &xml[at..]))
                    };
                    match name {
                        CONTENT_TYPES => first_entry(&override_entry),
                        WORKBOOK_RELS => first_entry(&relationship),
                        _ => None,
                    }
                });
            },
            vec![value("Model", "B2", json!(400.0))],
        );
        exported.assert_retained();
        assert!(exported
            .source_part(CONTENT_TYPES)
            .contains(&override_entry));
        assert!(exported.source_part(WORKBOOK_RELS).contains(&relationship));
        assert!(!has_part(&exported.output, "xl/calcChain.xml"), "{shape:?}");
        assert_eq!(
            exported.part(WORKBOOK_RELS),
            exported
                .source_part(WORKBOOK_RELS)
                .replace(&relationship, ""),
            "{shape:?}"
        );
        let manifest = format!(
            "<{ct}Override PartName=\"/{MANIFEST}\" ContentType=\"application/xml\"/></{ct}Types>"
        );
        assert_eq!(
            exported.part(CONTENT_TYPES),
            exported
                .source_part(CONTENT_TYPES)
                .replace(&override_entry, "")
                .replace(&format!("</{ct}Types>"), &manifest),
            "{shape:?}"
        );
        if let Some(seen) = exported.openpyxl("", "print(wb['Model']['B2'].value)") {
            assert_eq!(seen, "400", "{shape:?}");
        }
    }
}

/// What the old manifest writer left of a prefixed package: both wiring
/// parts replaced by a template that knows only the manifest. The check
/// the export now runs before committing refuses it.
#[test]
fn a_package_that_lost_its_workbook_wiring_is_refused() {
    let exported = export_shape(
        Shape::WiringPrefixed,
        vec![value("Model", "B2", json!(400.0))],
    );
    exported.assert_retained();
    let verify = |path: &Path| crate::spreadsheet::xlsx_manifest::verify_exported_package(path);
    verify(&exported.output).unwrap();

    let template_types = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><Types xmlns=\"{TYPES}\">\
         <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.\
         relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/>\
         <Override PartName=\"/{MANIFEST}\" ContentType=\"application/xml\"/></Types>"
    );
    let template_rels = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><Relationships \
         xmlns=\"{RELATIONSHIPS}\"><Relationship Id=\"rIdGlassWorkSpreadsheetManifest\" \
         Type=\"https://glasswork.ai/relationships/spreadsheet-model-manifest\" \
         Target=\"{MANIFEST}\"/></Relationships>"
    );
    let broken = |name: &str, text: &str| {
        let copy = exported
            .output
            .with_file_name(format!("broken-{}.xlsx", name.len()));
        std::fs::copy(&exported.output, &copy).unwrap();
        add_part(&copy, name, text);
        copy
    };
    let no_type = verify(&broken(CONTENT_TYPES, &template_types)).unwrap_err();
    assert!(
        no_type.contains("would not open") && no_type.contains("not a workbook"),
        "{no_type}"
    );
    let no_relationship = verify(&broken(ROOT_RELS, &template_rels)).unwrap_err();
    assert!(
        no_relationship.contains("0 main document parts"),
        "{no_relationship}"
    );
    // The reader this was reported with refuses the first as well. (It
    // finds the workbook by content type alone, so it opens the second;
    // Excel follows the relationship.)
    let copy = broken(CONTENT_TYPES, &template_types);
    let script = format!(
        "import openpyxl\ntry:\n    openpyxl.load_workbook(r'''{}''')\n    print('opened')\n\
         except ModuleNotFoundError:\n    raise\nexcept Exception as error:\n    print(error)",
        copy.display()
    );
    if let Ok(run) = std::process::Command::new("python3")
        .arg("-c")
        .arg(&script)
        .output()
    {
        if !String::from_utf8_lossy(&run.stderr).contains("ModuleNotFoundError") {
            assert_eq!(
                String::from_utf8_lossy(&run.stdout).trim(),
                "File contains no valid workbook part"
            );
        }
    }
}

/// An export whose staged package fails the check reports the failure and
/// leaves the file already at the destination as it was, with no staging
/// file beside it. The destination here is the workbook the model was
/// imported from: the one existing file an export may replace.
#[test]
fn a_refused_export_does_not_touch_the_destination() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("book");
    std::fs::create_dir_all(&folder).unwrap();
    let source = folder.join("source.xlsx");
    write_fixture(&source, Shape::Control);
    // The package types its workbook as plain XML: the import, which goes
    // by part names, reads it; no other reader finds a workbook in it.
    rewrite(&source, |name, xml| {
        (name == CONTENT_TYPES).then(|| xml.replace(WORKBOOK_TYPE, "application/xml"))
    });
    let before = std::fs::read(&source).unwrap();

    let result = edit_and_export_to(
        &source,
        &source,
        &dir.path().join("models"),
        vec![value("Model", "B2", json!(400.0))],
    );
    let error = result.expect_err("an export no reader can open must not report success");
    assert!(
        error.contains("would not open") && error.contains("not a workbook"),
        "{error}"
    );
    assert!(
        std::fs::read(&source).unwrap() == before,
        "the destination changed"
    );
    let left: Vec<_> = std::fs::read_dir(&folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(left, ["source.xlsx"], "a staging file was left behind");
}

// ── Namespace bindings in worksheets, styles and shared strings ────

/// A value edit, a style edit, a column resize, a write past the bounds
/// and a new string on every shape: the retained package, and the same
/// document as the default-namespace control by expanded name and to an
/// independent reader.
#[test]
fn every_edit_gives_the_controls_document_under_every_spelling() {
    let control = export_shape(Shape::Control, every_edit());
    control.assert_retained();
    let described = control.openpyxl("", DESCRIBE);
    if let Some(described) = &described {
        // The control itself is right: values, formats, fonts, widths.
        for expected in [
            "Model visible A1:H20 [('A', 24.7109), ('B', 30.0), ('D', 9.7109)]",
            "A1 'Revenue' General Carlito 14.0 False False",
            "A2 'Costs' General Calibri 11.0 True False",
            "B1 1200.5 #,##0.00 Calibri 11.0 True False None solid FFFFFF00",
            "B2 400 General",
            "B3 '=SUM(B1:B2)' #,##0.00 Calibri 11.0 False False None solid FFFFFF00",
            "D1 '=10*2' 0.00\"x\" Calibri 11.0 False True FF112233",
            "A7 'Fresh' General",
            "H20 7 General",
            "Bare visible A1:A1 []",
        ] {
            assert!(
                described.contains(expected),
                "no {expected:?} in\n{described}"
            );
        }
    }
    for shape in SHAPES {
        let exported = export_shape(shape, every_edit());
        exported.assert_retained();
        assert_same_expanded(&exported, &control, &SPREADSHEET_PARTS);
        // The wiring is the control's too, where the shape did not set out
        // to type the workbook another way.
        if !matches!(
            shape,
            Shape::WorkbookTypedByDefault | Shape::WiringPrefixedTypedByDefault
        ) {
            assert_same_expanded(&exported, &control, &WIRING_PARTS);
        }
        // One column collection and a grown dimension, in the worksheet's
        // namespace.
        let sheet = exported.part(SHEET);
        assert_eq!(
            count_expanded(&sheet, &format!("<{{{MAIN}}}cols")),
            1,
            "{shape:?}"
        );
        assert_eq!(
            count_expanded(&sheet, &format!("<{{{MAIN}}}dimension ref=\"A1:H20\"")),
            1,
            "{shape:?}"
        );
        assert_eq!(
            count_expanded(&sheet, &format!("<{{{MAIN}}}c ")),
            9,
            "{shape:?}"
        );
        // The extensions no reader knows are still there, as written.
        for name in [SHEET, STYLES, STRINGS] {
            assert_eq!(
                count_expanded(&exported.part(name), "<{urn:glasswork:keep}marker"),
                1,
                "{shape:?}: {name}"
            );
        }
        // The source's own style items lead each collection unchanged.
        let (before, after) = (
            expanded(&exported.source_part(STYLES)),
            expanded(&exported.part(STYLES)),
        );
        for collection in ["fonts", "fills", "borders", "cellXfs"] {
            let (before, after) = (items(&before, collection), items(&after, collection));
            assert!(
                after.len() >= before.len() && after[..before.len()] == before[..],
                "{shape:?}: {collection} changed an original item"
            );
        }
        if let (Some(described), Some(seen)) = (&described, exported.openpyxl("", DESCRIBE)) {
            assert_eq!(&seen, described, "{shape:?}");
        }
        // A streaming reader trusts the dimension for the outlying cell.
        if let Some(seen) = exported.openpyxl(
            ", read_only=True",
            "rows = list(wb['Model'].iter_rows(values_only=True))\n\
             print(wb['Model'].calculate_dimension(), len(rows), rows[19][7], rows[6][0])",
        ) {
            assert_eq!(seen, "A1:H20 20 7 Fresh", "{shape:?}");
        }
    }
}

/// A new string joins the table after the last item and before the
/// extension, under the table's own spelling; every original item keeps
/// its index and its text, rich runs included, and the counts stay true.
#[test]
fn a_new_string_is_spliced_into_the_shared_strings_as_written() {
    for shape in [Shape::Control, Shape::Mixed] {
        let exported = export_shape(shape, vec![value("Model", "A7", json!("Fresh"))]);
        exported.assert_retained();
        let (before, after) = (exported.source_part(STRINGS), exported.part(STRINGS));
        // What the fixture's table declares: three cells, three strings.
        assert!(before.contains("count=\"3\" uniqueCount=\"3\""), "{before}");
        // The new item is spelled as the table's root is; the extension
        // list it goes ahead of keeps its own spelling.
        let item = "<si><t>Fresh</t></si>";
        let ext_list = match shape {
            Shape::Mixed => "<x:extLst>",
            _ => "<extLst>",
        };
        assert_eq!(
            after,
            before
                .replace(
                    "count=\"3\" uniqueCount=\"3\"",
                    "count=\"4\" uniqueCount=\"4\""
                )
                .replacen(ext_list, &format!("{item}{ext_list}"), 1),
            "{shape:?}"
        );
        assert_eq!(
            count_expanded(&after, &format!("<{{{MAIN}}}si")),
            4,
            "{shape:?}"
        );
        if let Some(seen) = exported.openpyxl(
            "",
            "ws = wb['Model']\nprint([ws[c].value for c in ('A1', 'A2', 'A3', 'A7')])",
        ) {
            assert_eq!(seen, "['Revenue', 'Costs', 'Total', 'Fresh']", "{shape:?}");
        }
    }
}

/// Children of another namespace that share a local name with a font's or
/// a cell format's own (`b`, `color`, `alignment`) are not that font's
/// emphasis or that format's alignment: the edit replaces the part's own
/// and carries the others, and an item of another namespace inside a
/// collection takes no index.
#[test]
fn foreign_children_with_spreadsheet_names_are_carried_not_replaced() {
    const KEEP: &str = "urn:glasswork:keep";
    let foreign = |name: &str, xml: &str| -> Option<String> {
        if name != STYLES {
            return None;
        }
        // The fonts gain a foreign item at the front; every font gains a
        // foreign bold and color; every cell format a foreign alignment.
        let fonts = &xml[element_spans(xml, "fonts")[0].clone()];
        let fonts_open = &fonts[..fonts.find('>').unwrap() + 1];
        let xml = xml.replacen(
            fonts_open,
            &format!("{fonts_open}<k:font><k:b/></k:font>"),
            1,
        );
        let mut out = String::new();
        let mut cursor = 0;
        for span in element_spans(&xml, "font") {
            out.push_str(&xml[cursor..span.end - "</font>".len()]);
            out.push_str("<k:b/><k:color k:theme=\"9\"/></font>");
            cursor = span.end;
        }
        out.push_str(&xml[cursor..]);
        let cell_formats = element_spans(&out, "cellXfs")[0].clone();
        let formats =
            out[cell_formats.clone()].replace("\"/>", "\"><k:alignment k:vertical=\"odd\"/></xf>");
        out.replace_range(cell_formats, &formats);
        Some(declare_on_root(&out, &format!("xmlns:k=\"{KEEP}\"")))
    };
    let edit = || {
        vec![SpreadsheetModelOperation::SetCellStyles {
            sheet_name: "Model".into(),
            styles: vec![
                // A1's font is bold: clearing it removes the font's own
                // `<b/>` and must leave `<k:b/>`.
                SpreadsheetCellStyleEdit {
                    cell: "A1".into(),
                    bold: Some(Some(false)),
                    font_color: Some(Some("#112233".into())),
                    ..Default::default()
                },
                serde_json::from_value(json!({"cell": "B1", "align": {"h": "center"}})).unwrap(),
            ],
        }]
    };
    let own = |local: &str| format!("<{{{MAIN}}}{local}");
    let kept = |local: &str| format!("<{{{KEEP}}}{local}");
    let count = |lines: &[String], starts: &str| {
        lines.iter().filter(|line| line.starts_with(starts)).count()
    };
    for prefixed in [false, true] {
        let exported = export_fixture(
            &format!("foreign children, prefixed {prefixed}"),
            |path| {
                write_base(path);
                rewrite(path, foreign);
                if prefixed {
                    rewrite(path, |name, xml| {
                        (name == STYLES || name == SHEET).then(|| spell(xml, MAIN, "x"))
                    });
                }
            },
            edit(),
        );
        exported.assert_retained();
        let (before, after) = (
            expanded(&exported.source_part(STYLES)),
            expanded(&exported.part(STYLES)),
        );
        let (fonts, formats) = (items(&after, "fonts"), items(&after, "cellXfs"));
        // The source's items lead each collection unchanged, and the
        // foreign item at the front of the fonts is still the only one.
        for collection in ["fonts", "cellXfs"] {
            let (before, after) = (items(&before, collection), items(&after, collection));
            assert!(after.len() > before.len(), "{collection} gained nothing");
            assert_eq!(after[..before.len()], before[..], "{collection}");
        }
        assert_eq!(count(&after, &kept("font")), 1);
        // Every font, appended ones included, carries the foreign pair once.
        for font in &fonts {
            assert_eq!(count(font, &kept("b")), 1, "{font:?}");
            assert_eq!(count(font, &kept("color")), 1, "{font:?}");
        }
        // Every cell format carries the foreign alignment once.
        for format in &formats {
            assert_eq!(count(format, &kept("alignment")), 1, "{format:?}");
        }

        let sheet = expanded(&exported.part(SHEET));
        let format_of = |cell: &str| {
            let line = sheet
                .iter()
                .find(|line| line.starts_with(&own("c")) && line.contains(&format!("r={cell:?}")))
                .unwrap();
            let at = line.find(" s=\"").unwrap() + 4;
            let index: usize = line[at..at + line[at..].find('"').unwrap()]
                .parse()
                .unwrap();
            &formats[index]
        };
        let number = |line: &str, name: &str| -> usize {
            let at = line.find(&format!(" {name}=\"")).unwrap() + name.len() + 3;
            line[at..at + line[at..].find('"').unwrap()]
                .parse()
                .unwrap()
        };
        // A1: the face and size it had, the model's color, no bold of its
        // own. Its font index counts SpreadsheetML fonts only.
        let font = &fonts[number(&format_of("A1")[0], "fontId")];
        assert!(
            font.iter()
                .any(|line| line.contains("name val=\"Carlito\"")),
            "{font:?}"
        );
        assert!(
            font.iter().any(|line| line.contains("sz val=\"14\"")),
            "{font:?}"
        );
        assert!(
            font.iter()
                .any(|line| line.contains("color rgb=\"FF112233\"")),
            "{font:?}"
        );
        assert_eq!(count(font, &own("b")), 0, "{font:?}");
        assert_eq!(count(font, &own("color")), 1, "{font:?}");
        // B1: one alignment of its own, centered, beside the foreign one.
        let format = format_of("B1");
        assert_eq!(count(format, &own("alignment")), 1, "{format:?}");
        assert!(
            format.iter().any(|line| line.starts_with(&own("alignment"))
                && line.contains("horizontal=\"center\"")),
            "{format:?}"
        );
        assert!(
            format.iter().any(|line| line.contains("vertical=\"odd\"")),
            "{format:?}"
        );
    }
}

// ── A six-sheet LBO ────────────────────────────────────────────────

/// The model's numbers for an interest rate, by the same recurrence its
/// formulas write.
struct Lbo {
    enterprise_value: f64,
    debt: f64,
    equity: f64,
    ebitda: [f64; 5],
    cash_flow: [f64; 5],
    opening: [f64; 5],
    interest: [f64; 5],
    paydown: [f64; 5],
    closing: [f64; 5],
    exit_value: f64,
    exit_equity: f64,
    multiple: f64,
    annual_return: f64,
}

const ENTRY_EBITDA: f64 = 100.0;
const ENTRY_MULTIPLE: f64 = 8.0;
const LEVERAGE: f64 = 5.0;
const GROWTH: f64 = 0.05;
const EXIT_MULTIPLE: f64 = 8.0;
const CONVERSION: f64 = 0.6;
const YEARS: f64 = 5.0;

fn lbo(rate: f64) -> Lbo {
    let enterprise_value = ENTRY_EBITDA * ENTRY_MULTIPLE;
    let debt = ENTRY_EBITDA * LEVERAGE;
    let equity = enterprise_value - debt;
    let (mut ebitda, mut cash_flow) = ([0.0; 5], [0.0; 5]);
    let (mut opening, mut interest, mut paydown, mut closing) =
        ([0.0; 5], [0.0; 5], [0.0; 5], [0.0; 5]);
    for year in 0..5 {
        let previous = if year == 0 {
            ENTRY_EBITDA
        } else {
            ebitda[year - 1]
        };
        ebitda[year] = previous * (1.0 + GROWTH);
        cash_flow[year] = ebitda[year] * CONVERSION;
        opening[year] = if year == 0 { debt } else { closing[year - 1] };
        interest[year] = opening[year] * rate;
        paydown[year] = cash_flow[year] - interest[year];
        closing[year] = opening[year] - paydown[year];
    }
    let exit_value = ebitda[4] * EXIT_MULTIPLE;
    let exit_equity = exit_value - closing[4];
    let multiple = exit_equity / equity;
    Lbo {
        enterprise_value,
        debt,
        equity,
        ebitda,
        cash_flow,
        opening,
        interest,
        paydown,
        closing,
        exit_value,
        exit_equity,
        multiple,
        annual_return: multiple.powf(1.0 / YEARS) - 1.0,
    }
}

const LBO_SHEETS: [&str; 6] = [
    "Assumptions",
    "Sources",
    "Operating",
    "Debt",
    "Returns",
    "Summary",
];
/// Sources 3, Operating 10, Debt 20, Returns 6, Summary 3.
const LBO_FORMULAS: usize = 42;

/// Six sheets in Carlito with set column widths and number formats, every
/// formula carrying the result it has at an 8% rate.
fn write_lbo(path: &Path) {
    let at = lbo(0.08);
    let face = || Format::new().set_font_name("Carlito").set_font_size(10);
    let label = face();
    let heading = face().set_bold();
    let number = face().set_num_format("#,##0.00");
    let percent = face().set_num_format("0.00%");
    let multiple = face().set_num_format("0.00\"x\"");
    let mut workbook = Workbook::new();
    let columns = ["B", "C", "D", "E", "F"];

    let sheet = workbook.add_worksheet().set_name("Assumptions").unwrap();
    sheet.set_column_width(0, 28).unwrap();
    sheet.set_column_width(1, 14).unwrap();
    sheet
        .write_string_with_format(0, 0, "Assumptions", &heading)
        .unwrap();
    let inputs: [(&str, f64, &Format); 8] = [
        ("Entry EBITDA", ENTRY_EBITDA, &number),
        ("Entry multiple", ENTRY_MULTIPLE, &multiple),
        ("Debt / EBITDA", LEVERAGE, &multiple),
        ("Interest rate", 0.08, &percent),
        ("EBITDA growth", GROWTH, &percent),
        ("Exit multiple", EXIT_MULTIPLE, &multiple),
        ("Cash conversion", CONVERSION, &percent),
        ("Years", YEARS, &number),
    ];
    for (index, (name, input, format)) in inputs.iter().enumerate() {
        let row = index as u32 + 1;
        sheet
            .write_string_with_format(row, 0, *name, &label)
            .unwrap();
        sheet
            .write_number_with_format(row, 1, *input, format)
            .unwrap();
    }

    let formula = |text: &str, result: f64| Formula::new(text).set_result(result.to_string());
    let sheet = workbook.add_worksheet().set_name("Sources").unwrap();
    sheet.set_column_width(0, 22).unwrap();
    sheet.set_column_width(1, 16).unwrap();
    sheet
        .write_string_with_format(0, 0, "Sources and uses", &heading)
        .unwrap();
    for (row, name, text, result) in [
        (
            1,
            "Enterprise value",
            "=Assumptions!B2*Assumptions!B3",
            at.enterprise_value,
        ),
        (2, "Debt", "=Assumptions!B2*Assumptions!B4", at.debt),
        (3, "Equity", "=B2-B3", at.equity),
    ] {
        sheet
            .write_string_with_format(row, 0, name, &label)
            .unwrap();
        sheet
            .write_formula_with_format(row, 1, formula(text, result), &number)
            .unwrap();
    }

    let sheet = workbook.add_worksheet().set_name("Operating").unwrap();
    sheet.set_column_width(0, 18).unwrap();
    sheet
        .write_string_with_format(0, 0, "Operating model", &heading)
        .unwrap();
    sheet
        .write_string_with_format(1, 0, "EBITDA", &label)
        .unwrap();
    sheet
        .write_string_with_format(2, 0, "Cash flow", &label)
        .unwrap();
    for year in 0..5 {
        let (column, col) = (columns[year], year as u16 + 1);
        sheet.set_column_width(col, 11.5).unwrap();
        let previous = match year {
            0 => "Assumptions!$B$2".to_string(),
            _ => format!("{}2", columns[year - 1]),
        };
        sheet
            .write_formula_with_format(
                1,
                col,
                formula(
                    &format!("={previous}*(1+Assumptions!$B$6)"),
                    at.ebitda[year],
                ),
                &number,
            )
            .unwrap();
        sheet
            .write_formula_with_format(
                2,
                col,
                formula(&format!("={column}2*Assumptions!$B$8"), at.cash_flow[year]),
                &number,
            )
            .unwrap();
    }

    let sheet = workbook.add_worksheet().set_name("Debt").unwrap();
    sheet.set_column_width(0, 18).unwrap();
    sheet
        .write_string_with_format(0, 0, "Debt schedule", &heading)
        .unwrap();
    for (row, name) in [
        (1, "Opening"),
        (2, "Interest"),
        (3, "Paydown"),
        (4, "Closing"),
    ] {
        sheet
            .write_string_with_format(row, 0, name, &label)
            .unwrap();
    }
    for year in 0..5 {
        let (column, col) = (columns[year], year as u16 + 1);
        sheet.set_column_width(col, 11.5).unwrap();
        let opening = match year {
            0 => "=Sources!$B$3".to_string(),
            _ => format!("={}5", columns[year - 1]),
        };
        for (row, text, result) in [
            (1, opening, at.opening[year]),
            (2, format!("={column}2*Assumptions!$B$5"), at.interest[year]),
            (
                3,
                format!("=Operating!{column}3-{column}3"),
                at.paydown[year],
            ),
            (4, format!("={column}2-{column}4"), at.closing[year]),
        ] {
            sheet
                .write_formula_with_format(row, col, formula(&text, result), &number)
                .unwrap();
        }
    }

    let sheet = workbook.add_worksheet().set_name("Returns").unwrap();
    sheet.set_column_width(0, 22).unwrap();
    sheet.set_column_width(1, 16).unwrap();
    sheet
        .write_string_with_format(0, 0, "Returns", &heading)
        .unwrap();
    let returns: [(&str, &str, f64, &Format); 6] = [
        ("Exit EBITDA", "=Operating!F2", at.ebitda[4], &number),
        ("Exit value", "=B2*Assumptions!B7", at.exit_value, &number),
        ("Exit debt", "=Debt!F5", at.closing[4], &number),
        ("Exit equity", "=B3-B4", at.exit_equity, &number),
        ("Equity multiple", "=B5/Sources!B4", at.multiple, &multiple),
        (
            "Annualized return",
            "=B6^(1/Assumptions!B9)-1",
            at.annual_return,
            &percent,
        ),
    ];
    for (index, (name, text, result, format)) in returns.iter().enumerate() {
        let row = index as u32 + 1;
        sheet
            .write_string_with_format(row, 0, *name, &label)
            .unwrap();
        sheet
            .write_formula_with_format(row, 1, formula(text, *result), format)
            .unwrap();
    }

    let sheet = workbook.add_worksheet().set_name("Summary").unwrap();
    sheet.set_column_width(0, 22).unwrap();
    sheet.set_column_width(1, 16).unwrap();
    sheet
        .write_string_with_format(0, 0, "Summary", &heading)
        .unwrap();
    let summary: [(&str, &str, f64, &Format); 3] = [
        ("Exit debt", "=Returns!B4", at.closing[4], &number),
        ("Equity multiple", "=Returns!B6", at.multiple, &multiple),
        (
            "Annualized return",
            "=Returns!B7",
            at.annual_return,
            &percent,
        ),
    ];
    for (index, (name, text, result, format)) in summary.iter().enumerate() {
        let row = index as u32 + 1;
        sheet
            .write_string_with_format(row, 0, *name, &label)
            .unwrap();
        sheet
            .write_formula_with_format(row, 1, formula(text, *result), format)
            .unwrap();
    }
    workbook.save(path).unwrap();
}

/// The reported workbook's shape: worksheets and styles under a prefix,
/// content types and relationships under prefixes, the rest default.
fn lbo_as_reported(name: &str, xml: &str) -> Option<String> {
    let worksheet = name.starts_with("xl/worksheets/") && !is_relationships(name);
    if worksheet || name == STYLES {
        Some(spell(xml, MAIN, "x"))
    } else if name == CONTENT_TYPES {
        Some(spell(xml, TYPES, "ct"))
    } else if is_relationships(name) {
        Some(spell(xml, RELATIONSHIPS, "rel"))
    } else {
        None
    }
}

/// Formulas, formats, fonts and widths as an independent reader has them.
const DESCRIBE_FORMATTING: &str = r#"
for ws in wb:
    widths = sorted((k, round(v.width, 4)) for k, v in ws.column_dimensions.items() if v.width)
    print(ws.title, ws.sheet_state, widths)
    for row in ws.iter_rows():
        for c in row:
            if c.value is not None:
                print(' ', c.coordinate, c.number_format, c.font.name, c.font.sz, c.font.b,
                      c.value if isinstance(c.value, str) else '')
"#;

/// The reported edit: the interest rate goes from 8% to 10%, no formatting
/// touched. Mixed-namespace and default-namespace packages both keep the
/// package, all six sheets, every formula, the fonts, widths and formats,
/// and hold the results the model has at 10%.
#[test]
fn a_six_sheet_lbo_keeps_its_package_formulas_and_formatting_after_a_rate_change() {
    let edit = || vec![value("Assumptions", "B5", json!(0.10))];
    let formulas = |path: &Path| {
        crate::spreadsheet::package_integrity::inspect_workbook_integrity(path)
            .unwrap()
            .sheet_formulas()
            .clone()
    };
    for (label, reported) in [("default", false), ("mixed", true)] {
        let exported = export_fixture(
            &format!("{label} LBO"),
            |path| {
                write_lbo(path);
                if reported {
                    rewrite(path, lbo_as_reported);
                }
            },
            edit(),
        );
        exported.assert_retained();
        assert_eq!(manifest_registrations(&exported), (1, 1), "{label}");
        crate::spreadsheet::xlsx_manifest::verify_exported_package(&exported.output).unwrap();

        // Every formula is where it was, as written.
        let (before, after) = (formulas(&exported.source), formulas(&exported.output));
        assert_eq!(
            before.values().map(Vec::len).sum::<usize>(),
            LBO_FORMULAS,
            "{label}"
        );
        assert_eq!(after, before, "{label}: a formula changed");

        // Neither the shared strings nor the styles were touched at all;
        // each sheet's column collection is the source's.
        assert_eq!(
            exported.part(STRINGS),
            exported.source_part(STRINGS),
            "{label}"
        );
        assert_eq!(
            exported.part(STYLES),
            exported.source_part(STYLES),
            "{label}: no cell was restyled"
        );
        for index in 1..=6 {
            let name = format!("xl/worksheets/sheet{index}.xml");
            let cols = |xml: &str| -> Vec<String> {
                let lines = expanded(xml);
                lines
                    .into_iter()
                    .filter(|line| line.starts_with(&format!("<{{{MAIN}}}col ")))
                    .collect()
            };
            let (before, after) = (exported.source_part(&name), exported.part(&name));
            assert!(!cols(&before).is_empty(), "{label}: {name}");
            assert_eq!(cols(&after), cols(&before), "{label}: {name} widths");
        }

        let Some(sheets) =
            exported.openpyxl("", "print([(ws.title, ws.sheet_state) for ws in wb])")
        else {
            continue;
        };
        assert_eq!(
            sheets,
            format!(
                "[{}]",
                LBO_SHEETS
                    .iter()
                    .map(|name| format!("('{name}', 'visible')"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            "{label}"
        );
        // Fonts, widths and number formats, cell by cell, are the source's.
        let source_formatting = openpyxl(&exported.source, "", DESCRIBE_FORMATTING, label).unwrap();
        assert!(
            source_formatting.contains("Carlito 10.0"),
            "{source_formatting}"
        );
        assert!(
            !source_formatting.contains("Calibri"),
            "{source_formatting}"
        );
        assert_eq!(
            exported.openpyxl("", DESCRIBE_FORMATTING).unwrap(),
            source_formatting,
            "{label}: formatting changed"
        );
        // The saved results are the model's at a 10% rate.
        let at = lbo(0.10);
        let seen = exported
            .openpyxl(
                ", data_only=True",
                "cells = [('Assumptions', 'B5'), ('Debt', 'B3'), ('Debt', 'F5'), ('Returns', 'B4'), \
                 ('Returns', 'B5'), ('Returns', 'B6'), ('Returns', 'B7'), ('Summary', 'B2'), \
                 ('Summary', 'B3'), ('Summary', 'B4'), ('Operating', 'F2'), ('Sources', 'B4')]\n\
                 print(' '.join(f'{wb[s][c].value:.6f}' for s, c in cells))",
            )
            .unwrap();
        let expected = [
            0.10,
            at.interest[0],
            at.closing[4],
            at.closing[4],
            at.exit_equity,
            at.multiple,
            at.annual_return,
            at.closing[4],
            at.multiple,
            at.annual_return,
            at.ebitda[4],
            at.equity,
        ]
        .map(|number| format!("{number:.6}"))
        .join(" ");
        assert_eq!(seen, expected, "{label}: recalculated results");
        // The rate change moved them: these are not the 8% results.
        assert!((at.closing[4] - lbo(0.08).closing[4]).abs() > 1.0);
    }
}

// ── Styles the file already had ────────────────────────────────────

/// One attribute of an expanded start-tag line.
fn attr(line: &str, name: &str) -> Option<String> {
    let start = line.find(&format!(" {name}=\""))? + name.len() + 3;
    let end = line[start..].find('"')?;
    Some(line[start..start + end].to_string())
}

/// Each cell's style index in a worksheet, by reference.
fn cell_styles(sheet_xml: &str) -> BTreeMap<String, Option<String>> {
    expanded(sheet_xml)
        .iter()
        .filter(|line| line.starts_with(&format!("<{{{MAIN}}}c ")))
        .map(|line| (attr(line, "r").unwrap(), attr(line, "s")))
        .collect()
}

/// The start tag of the cellXf a cell points at.
fn cell_xf(exported: &Exported, sheet: &str, cell: &str) -> String {
    let index: usize = cell_styles(&exported.part(sheet))[cell]
        .as_deref()
        .unwrap_or_else(|| panic!("{}: {cell} has no style", exported.label))
        .parse()
        .unwrap();
    items(&expanded(&exported.part(STYLES)), "cellXfs")[index][0].clone()
}

/// Import records a styled cell's style in the model. That is the file's
/// formatting, not an edit: restyling one cell composes one font and one
/// cell format for that cell, changes only what was asked (a theme color
/// stays a theme color), and leaves every other cell's index alone.
#[test]
fn a_style_edit_composes_only_the_cell_it_touches() {
    let edit = vec![SpreadsheetModelOperation::SetCellStyles {
        sheet_name: "Model".into(),
        styles: vec![SpreadsheetCellStyleEdit {
            cell: "D1".into(),
            bold: Some(Some(true)),
            ..Default::default()
        }],
    }];
    for shape in [Shape::Control, Shape::Reported] {
        let exported = export_shape(shape, edit.clone());
        exported.assert_retained();
        let (before, after) = (
            expanded(&exported.source_part(STYLES)),
            expanded(&exported.part(STYLES)),
        );
        for (collection, added) in [
            ("numFmts", 0),
            ("fonts", 1),
            ("fills", 0),
            ("borders", 0),
            ("cellXfs", 1),
        ] {
            let (before, after) = (items(&before, collection), items(&after, collection));
            assert_eq!(after.len(), before.len() + added, "{shape:?}: {collection}");
            assert_eq!(after[..before.len()], before[..], "{shape:?}: {collection}");
        }

        let (before_cells, after_cells) = (
            cell_styles(&exported.source_part(SHEET)),
            cell_styles(&exported.part(SHEET)),
        );
        for (cell, style) in &before_cells {
            if cell != "D1" {
                assert_eq!(&after_cells[cell], style, "{shape:?}: {cell} was restyled");
            }
        }
        assert_ne!(after_cells["D1"], before_cells["D1"], "{shape:?}");

        // The new font is the italic theme-colored original plus bold.
        let fonts = items(&after, "fonts");
        let original_xf: usize = before_cells["D1"].as_deref().unwrap().parse().unwrap();
        let original_font: usize = attr(&items(&before, "cellXfs")[original_xf][0], "fontId")
            .unwrap()
            .parse()
            .unwrap();
        let color = format!("<{{{MAIN}}}color theme=\"1\"");
        assert!(
            fonts[original_font].contains(&color),
            "{shape:?}: {fonts:?}"
        );
        let mut expected = fonts[original_font].clone();
        expected.insert(1, format!("<{{{MAIN}}}b"));
        expected.insert(2, "/".to_string());
        assert_eq!(fonts.last().unwrap(), &expected, "{shape:?}");
        // The new cell format differs from the original in its font alone.
        let composed = cell_xf(&exported, SHEET, "D1");
        let font_id = (fonts.len() - 1).to_string();
        assert_eq!(
            attr(&composed, "fontId"),
            Some(font_id.clone()),
            "{shape:?}"
        );
        assert_eq!(
            attr(&composed, "applyFont").as_deref(),
            Some("1"),
            "{shape:?}"
        );
        let rest = |line: &str, font: &str| {
            line.replace(&format!(" fontId=\"{font}\""), "")
                .replace(" applyFont=\"1\"", "")
        };
        assert_eq!(
            rest(&composed, &font_id),
            rest(
                &items(&before, "cellXfs")[original_xf][0],
                &original_font.to_string()
            ),
            "{shape:?}"
        );
    }
}

/// A font the import models nothing of (a face and a size, no emphasis, no
/// color) still belongs to its cell: a new number format is composed over
/// the cell's own format, not over the workbook default.
#[test]
fn a_number_format_edit_keeps_the_cells_own_font() {
    let exported = export_fixture(
        "face only",
        |path| {
            write_lbo(path);
            rewrite(path, |name, xml| {
                let color = "<color theme=\"1\"/>";
                (name == STYLES).then(|| {
                    assert!(xml.contains(color), "{xml}");
                    xml.replace(color, "")
                })
            });
        },
        vec![SpreadsheetModelOperation::SetCells {
            sheet_name: "Assumptions".into(),
            cells: vec![SpreadsheetCellEdit {
                cell_ref: "B2".into(),
                value: Some(json!(ENTRY_EBITDA)),
                formula: None,
                cached_value_type: None,
                number_format: Some(crate::sheet_core::ops::SpreadsheetNumberFormat::Code(
                    "0.0".into(),
                )),
            }],
        }],
    );
    exported.assert_retained();
    let (before, after) = (
        expanded(&exported.source_part(STYLES)),
        expanded(&exported.part(STYLES)),
    );
    assert_eq!(items(&after, "fonts"), items(&before, "fonts"));
    let (before_cells, after_cells) = (
        cell_styles(&exported.source_part(SHEET)),
        cell_styles(&exported.part(SHEET)),
    );
    for (cell, style) in &before_cells {
        if cell != "B2" {
            assert_eq!(&after_cells[cell], style, "{cell} was restyled");
        }
    }
    let original_xf: usize = before_cells["B2"].as_deref().unwrap().parse().unwrap();
    let original = &items(&before, "cellXfs")[original_xf][0];
    let composed = cell_xf(&exported, SHEET, "B2");
    assert_ne!(attr(original, "fontId").as_deref(), Some("0"), "{original}");
    assert_eq!(attr(&composed, "fontId"), attr(original, "fontId"));
    assert_ne!(attr(&composed, "numFmtId"), attr(original, "numFmtId"));
    if let Some(seen) = exported.openpyxl(
        "",
        "c = wb['Assumptions']['B2']\nprint(c.number_format, c.font.name, c.font.sz)",
    ) {
        assert_eq!(seen, "0.0 Carlito 10.0");
    }
}
