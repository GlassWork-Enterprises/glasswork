//! Excel 2003 XML workbooks are commonly delivered with an `.xls` suffix.
//! Decode their cells into the same legacy import model as BIFF; publication,
//! calculation, source preservation and limitations remain owned by that path.
use super::*;
use quick_xml::{events::Event, name::ResolveResult, NsReader};
use std::io::Read;

const SS: &[u8] = b"urn:schemas-microsoft-com:office:spreadsheet";
const EXCEL: &[u8] = b"urn:schemas-microsoft-com:office:excel";

#[derive(Default)]
struct XmlSheet {
    name: String,
    cells: Vec<SpreadsheetImportCell>,
    metadata: LegacyXlsCellMetadata,
    formulas: BTreeMap<String, String>,
    visibility: String,
    has_table: bool,
}

#[derive(Default)]
struct XmlCell {
    row: usize,
    column: usize,
    kind: Option<String>,
    text: String,
    formula: Option<String>,
}

pub(super) fn read_if_xml(
    path: &str,
    row_limit: Option<usize>,
    progress: &mut impl FnMut(&str, String, Option<usize>, Option<usize>) -> Result<(), String>,
) -> Result<Option<ImportedSpreadsheetModel>, String> {
    let mut file = std::fs::File::open(path).map_err(|error| error.to_string())?;
    let mut prefix = [0; 256];
    let length = file.read(&mut prefix).map_err(|error| error.to_string())?;
    let prefix = &prefix[..length];
    if prefix.starts_with(&[0xff, 0xfe]) || prefix.starts_with(&[0xfe, 0xff]) {
        return Err("This XML XLS uses UTF-16 encoding. Save it as XLSX in Excel or LibreOffice and try again.".into());
    }
    let prefix = prefix.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(prefix);
    if prefix
        .iter()
        .copied()
        .find(|byte| !byte.is_ascii_whitespace())
        != Some(b'<')
    {
        return Ok(None);
    }
    let limit = crate::spreadsheet::operation::DEFAULT_MAX_UNCOMPRESSED_ZIP_BYTES;
    let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > limit {
        return Err("XML XLS exceeds the spreadsheet import size limit.".into());
    }
    let xml = std::str::from_utf8(&bytes)
        .map_err(|_| "XML XLS must use UTF-8. Save it as XLSX and try again.")?;
    parse(xml, row_limit, progress)
        .map(Some)
        .map_err(|error| format!("Could not read Excel XML workbook: {error}"))
}

fn parse(
    xml: &str,
    row_limit: Option<usize>,
    progress: &mut impl FnMut(&str, String, Option<usize>, Option<usize>) -> Result<(), String>,
) -> Result<ImportedSpreadsheetModel, String> {
    let mut reader = NsReader::from_str(xml.trim_start_matches('\u{feff}'));
    let mut parents = Vec::<(Vec<u8>, String)>::new();
    let mut sheets = Vec::<XmlSheet>::new();
    let mut cell: Option<XmlCell> = None;
    let mut row = 0;
    let mut next_row = 1;
    let mut next_column = 1;
    let mut table_left = 1;
    let mut in_data = false;
    let mut saw_root = false;
    loop {
        let (namespace, event) = reader
            .read_resolved_event()
            .map_err(|error| error.to_string())?;
        let namespace = match namespace {
            ResolveResult::Bound(namespace) => namespace.as_ref().to_vec(),
            _ => Vec::new(),
        };
        match event {
            Event::Start(ref start) | Event::Empty(ref start) => {
                let empty = matches!(event, Event::Empty(_));
                let local = String::from_utf8_lossy(start.local_name().as_ref()).into_owned();
                if parents.len() >= 128 {
                    return Err("XML nesting exceeds the import limit.".into());
                }
                if parents.is_empty() {
                    if saw_root || namespace != SS || local != "Workbook" {
                        return Err("Expected an Excel SpreadsheetML Workbook, not HTML or another XML document. Save it as XLSX and try again.".into());
                    }
                    saw_root = true;
                }
                let mut attrs = BTreeMap::<String, String>::new();
                for attr in start.attributes() {
                    let attr = attr.map_err(|error| error.to_string())?;
                    let (ns, name) = reader.resolver().resolve_attribute(attr.key);
                    if matches!(ns, ResolveResult::Bound(ns) if ns.as_ref() == SS) {
                        attrs.insert(
                            String::from_utf8_lossy(name.as_ref()).into_owned(),
                            crate::ooxml::unescaped_value(&attr, reader.decoder())
                                .map_err(|error| error.to_string())?,
                        );
                    }
                }
                let parent = parents
                    .last()
                    .map(|(ns, name)| (ns.as_slice(), name.as_str()));
                if namespace == SS {
                    let expected_depth = match local.as_str() {
                        "Workbook" => Some(0),
                        "Worksheet" => Some(1),
                        "Table" => Some(2),
                        "Row" => Some(3),
                        "Cell" => Some(4),
                        _ => None,
                    };
                    if expected_depth.is_some_and(|depth| parents.len() != depth) {
                        return Err(format!(
                            "Unexpected {local} element placement in XML workbook"
                        ));
                    }
                    match (parent, local.as_str()) {
                        (Some((SS, "Workbook")), "Worksheet") => {
                            let name = attrs.get("Name").filter(|name| !name.is_empty()).ok_or("Worksheet is missing ss:Name")?.clone();
                            if sheets.iter().any(|sheet| sheet.name.eq_ignore_ascii_case(&name)) { return Err(format!("Duplicate worksheet name: {name}")); }
                            progress("sheet-values", format!("Reading Excel XML sheet: {name}"), Some(sheets.len()), None)?;
                            sheets.push(XmlSheet { name, ..Default::default() });
                            row = 0;
                            next_row = 1;
                            table_left = 1;
                        }
                        (Some((SS, "Worksheet")), "Table") => {
                            let sheet = sheets.last_mut().ok_or("Table is outside a worksheet")?;
                            if sheet.has_table { return Err("Multiple XML tables in one sheet require saving as XLSX first.".into()); }
                            sheet.has_table = true;
                            if index(&attrs, "TopCell", 1, XLSX_MAX_ROWS)? != 1 || index(&attrs, "LeftCell", 1, XLSX_MAX_COLUMNS)? != 1 {
                                return Err("Shifted XML tables require saving as XLSX first so absolute formula references remain correct.".into());
                            }
                            next_row = 1;
                            table_left = 1;
                        }
                        (Some((SS, "Table")), "Row") => {
                            row = index(&attrs, "Index", next_row, XLSX_MAX_ROWS)?;
                            if row < next_row { return Err("Row indices must increase.".into()); }
                            next_row = row + 1;
                            next_column = table_left;
                            if row % 256 == 0 { progress("sheet-values", "Reading Excel XML rows…".into(), Some(row), None)?; }
                        }
                        (Some((SS, "Row")), "Cell") => {
                            if row == 0 { return Err("Cell is outside a worksheet row".into()); }
                            let column = index(&attrs, "Index", next_column, XLSX_MAX_COLUMNS)?;
                            if column < next_column { return Err("Cell indices must increase.".into()); }
                            if attrs.contains_key("ArrayRange") { return Err("Array formulas in XML XLS require saving as XLSX in Excel or LibreOffice first.".into()); }
                            let span = attrs.get("MergeAcross").map(|value| value.parse::<usize>()).transpose().map_err(|_| "Invalid merged-cell span")?.unwrap_or(0);
                            next_column = span.checked_add(1).and_then(|span| column.checked_add(span)).filter(|value| *value <= XLSX_MAX_COLUMNS + 1).ok_or("Merged cell is outside worksheet bounds")?;
                            cell = Some(XmlCell { row, column, formula: attrs.get("Formula").cloned(), ..Default::default() });
                        }
                        (Some((SS, "Cell")), "Data") => {
                            let current = cell.as_mut().ok_or("Data appears outside a cell")?;
                            if current.kind.is_some() { return Err("A cell has multiple Data elements.".into()); }
                            current.kind = Some(attrs.get("Type").cloned().ok_or("Cell Data is missing ss:Type")?);
                            in_data = !empty;
                        }
                        (_, "NamedRange") => return Err("Named ranges in XML XLS require saving as XLSX in Excel or LibreOffice first.".into()),
                        _ => {}
                    }
                }
                if empty {
                    if namespace == SS && local == "Cell" {
                        finish_cell(&mut cell, sheets.last_mut())?;
                    }
                } else {
                    parents.push((namespace, local));
                }
            }
            Event::Text(_) | Event::GeneralRef(_) => {
                let text = crate::ooxml::event_text(&event).map_err(|error| error.to_string())?;
                if in_data {
                    cell.as_mut().ok_or("Missing cell")?.text.push_str(&text);
                } else if parents
                    .last()
                    .is_some_and(|(ns, name)| ns == EXCEL && name == "Visible")
                {
                    if let Some(sheet) = sheets.last_mut() {
                        sheet.visibility.push_str(&text);
                    }
                }
            }
            Event::CData(text) if in_data => {
                cell.as_mut().ok_or("Missing cell")?.text.push_str(
                    std::str::from_utf8(text.as_ref()).map_err(|error| error.to_string())?,
                )
            }
            Event::End(_) => {
                let (namespace, local) = parents.pop().ok_or("Unbalanced XML")?;
                if namespace == SS && local == "Data" {
                    in_data = false;
                }
                if namespace == SS && local == "Cell" {
                    finish_cell(&mut cell, sheets.last_mut())?;
                }
            }
            Event::DocType(_) => {
                return Err("XML XLS documents with a DTD are not supported.".into())
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if !parents.is_empty() || !saw_root || sheets.is_empty() {
        return Err("Workbook is incomplete or contains no worksheets.".into());
    }
    build_model(sheets, row_limit)
}

fn index(
    attrs: &BTreeMap<String, String>,
    key: &str,
    default: usize,
    maximum: usize,
) -> Result<usize, String> {
    attrs
        .get(key)
        .map(|value| {
            value
                .parse::<usize>()
                .map_err(|_| format!("Invalid ss:{key}"))
        })
        .unwrap_or(Ok(default))
        .and_then(|value| {
            if value > 0 && value <= maximum {
                Ok(value)
            } else {
                Err(format!("ss:{key} is outside worksheet bounds"))
            }
        })
}

fn finish_cell(cell: &mut Option<XmlCell>, sheet: Option<&mut XmlSheet>) -> Result<(), String> {
    let Some(cell) = cell.take() else {
        return Ok(());
    };
    let sheet = sheet.ok_or("Cell is outside a worksheet")?;
    let reference = format!("{}{}", column_label_zero_based(cell.column - 1), cell.row);
    if let Some(formula) = cell.formula {
        if !formula.starts_with('=') || formula.len() == 1 {
            return Err(format!("Invalid formula at {}!{reference}", sheet.name));
        }
        sheet.formulas.insert(reference.clone(), formula);
    }
    let Some(kind) = cell.kind else {
        if sheet.formulas.contains_key(&reference) {
            sheet
                .cells
                .push(((cell.row - 1, cell.column - 1), String::new()));
        }
        return Ok(());
    };
    let value = match kind.as_str() {
        "String" => Data::String(cell.text),
        "Number" => Data::Float(
            cell.text
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|value| value.is_finite())
                .ok_or_else(|| format!("Invalid number at {reference}"))?,
        ),
        "Boolean" => Data::Bool(match cell.text.trim() {
            "1" => true,
            "0" => false,
            _ => return Err(format!("Invalid boolean at {reference}")),
        }),
        "Error" => Data::Error(match cell.text.as_str() {
            "#DIV/0!" => calamine::CellErrorType::Div0,
            "#N/A" => calamine::CellErrorType::NA,
            "#NAME?" => calamine::CellErrorType::Name,
            "#NULL!" => calamine::CellErrorType::Null,
            "#NUM!" => calamine::CellErrorType::Num,
            "#REF!" => calamine::CellErrorType::Ref,
            "#VALUE!" => calamine::CellErrorType::Value,
            _ => {
                return Err(format!(
                    "Unsupported error constant at {reference}; save as XLSX first"
                ))
            }
        }),
        "DateTime" => {
            let date = chrono::NaiveDateTime::parse_from_str(&cell.text, "%Y-%m-%dT%H:%M:%S%.f")
                .or_else(|_| {
                    chrono::DateTime::parse_from_rfc3339(&cell.text).map(|date| date.naive_utc())
                })
                .map_err(|_| format!("Invalid date at {reference}"))?;
            let epoch = chrono::NaiveDate::from_ymd_opt(1899, 12, 31)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap();
            let mut serial =
                date.signed_duration_since(epoch).num_milliseconds() as f64 / 86_400_000.0;
            if date.date() >= chrono::NaiveDate::from_ymd_opt(1900, 3, 1).unwrap() {
                serial += 1.0;
            }
            sheet.metadata.number_formats.insert(
                reference.clone(),
                if serial.fract() == 0.0 {
                    "yyyy-mm-dd"
                } else {
                    "yyyy-mm-dd hh:mm:ss"
                }
                .into(),
            );
            Data::Float(serial)
        }
        _ => return Err(format!("Unsupported XML cell type {kind} at {reference}")),
    };
    let display = sheet.metadata.capture(reference, &value)?;
    sheet.cells.push(((cell.row - 1, cell.column - 1), display));
    Ok(())
}

fn build_model(
    sources: Vec<XmlSheet>,
    row_limit: Option<usize>,
) -> Result<ImportedSpreadsheetModel, String> {
    use crate::spreadsheet::ops::{SheetVisibility, SpreadsheetImportWarning};
    use crate::storage::spreadsheet_model::{
        self, CELL_VALUE_TYPES_METADATA_KEY, FORMULA_CACHE_VALUES_METADATA_KEY,
    };
    let sheet_names = sources
        .iter()
        .map(|sheet| sheet.name.clone())
        .collect::<Vec<_>>();
    let mut model = ImportedSpreadsheetModel {
        model_id: None,
        snapshot_id: None,
        duckdb_path: None,
        provenance_metadata: BTreeMap::new(),
        provenance_sources: Vec::new(),
        named_ranges: Vec::new(),
        sheets: Vec::new(),
        truncated: false,
    };
    let mut values = BTreeMap::new();
    let mut types = BTreeMap::new();
    let mut visibility = BTreeMap::new();
    for mut source in sources {
        let projected = project_spreadsheet_import_rows(&source.cells, None, row_limit)?;
        model.truncated |= projected.rows.len() < projected.total_rows;
        let imported = |cell: &str| {
            row_limit.is_none()
                || parse_cell_ref(cell).is_some_and(|(_, row)| {
                    row > projected.start_row && row <= projected.start_row + projected.rows.len()
                })
        };
        let mut formulas = source.metadata.error_literals;
        formulas.extend(crate::calc::r1c1_formulas_to_a1(
            &sheet_names,
            &source.name,
            source.formulas,
        )?);
        formulas.retain(|cell, _| imported(cell));
        source.metadata.values.retain(|cell, _| imported(cell));
        source.metadata.value_types.retain(|cell, _| imported(cell));
        source
            .metadata
            .number_formats
            .retain(|cell, _| imported(cell));
        values.insert(source.name.clone(), source.metadata.values);
        types.insert(source.name.clone(), source.metadata.value_types);
        visibility.insert(
            source.name.clone(),
            match source.visibility.trim() {
                "SheetHidden" => SheetVisibility::Hidden,
                "SheetVeryHidden" => SheetVisibility::VeryHidden,
                "" | "SheetVisible" => SheetVisibility::Visible,
                value => return Err(format!("Unknown worksheet visibility: {value}")),
            },
        );
        model.sheets.push(ImportedSpreadsheetSheet {
            name: source.name,
            rows: projected.rows,
            formulas,
            number_formats: source.metadata.number_formats,
            cell_styles: BTreeMap::new(),
            start_row: Some(projected.start_row + 1),
            start_column: Some(projected.start_column + 1),
            frozen_rows: 0,
            frozen_columns: 0,
        });
    }
    model.provenance_metadata.insert(
        FORMULA_CACHE_VALUES_METADATA_KEY.into(),
        serde_json::to_string(&values).map_err(|error| error.to_string())?,
    );
    model.provenance_metadata.insert(
        CELL_VALUE_TYPES_METADATA_KEY.into(),
        serde_json::to_string(&types).map_err(|error| error.to_string())?,
    );
    spreadsheet_model::store_sheet_visibility(&mut model.provenance_metadata, &visibility)
        .map_err(|error| error.to_string())?;
    spreadsheet_model::store_import_warnings(
        &mut model.provenance_metadata,
        &[SpreadsheetImportWarning::LegacyXls {}],
    )
    .map_err(|error| error.to_string())?;
    Ok(model)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/spreadsheet/legacy-spreadsheetml.xls")
    }

    #[test]
    fn spreadsheetml_bom_sparse_cells_types_and_formulas_are_retained() {
        let model = parse_spreadsheet_workbook_model(fixture().to_str().unwrap()).unwrap();
        assert_eq!(model.sheets.len(), 2);
        let sheet = &model.sheets[0];
        assert_eq!(sheet.rows[1][0], "00123");
        assert!(sheet.rows[2].is_empty());
        assert_eq!(sheet.rows[3][4], " ");
        assert_eq!(sheet.rows[3][5], "");
        assert_eq!(sheet.formulas["C2"], "=B2*2");
        assert_eq!(sheet.formulas["B4"], "=SUM(B2:B3)+Lookup!$A$1");
        assert_eq!(sheet.formulas["F2"], "=#N/A");
        assert!(!sheet.formulas.contains_key("G2"));
        let kinds: Value = serde_json::from_str(
            &model.provenance_metadata
                [crate::storage::spreadsheet_model::CELL_VALUE_TYPES_METADATA_KEY],
        )
        .unwrap();
        assert_eq!(kinds["Income"]["A2"], "s");
        assert_eq!(kinds["Income"]["B2"], "n");
        assert_eq!(kinds["Income"]["D2"], "b");
        assert_eq!(kinds["Income"]["F2"], "e");
        assert_eq!(kinds["Income"]["G2"], "s");
        assert_eq!(kinds["Income"]["H2"], "s");
        let preview =
            parse_spreadsheet_workbook_model_with_row_limit(fixture().to_str().unwrap(), Some(2))
                .unwrap();
        assert!(preview.truncated);
        assert!(!preview.sheets[0].formulas.contains_key("B4"));
    }

    #[test]
    fn spreadsheetml_reads_references_in_text_and_formulas() {
        // quick-xml reports `&amp;` as an event of its own between the text
        // around it; the reader joins it back.
        let xml = std::fs::read_to_string(fixture())
            .unwrap()
            .replace(
                "<Data ss:Type=\"String\">ACCOUNT</Data>",
                "<Data ss:Type=\"String\">R&amp;D &lt;draft&gt;</Data>",
            )
            .replace(
                "ss:Formula=\"=RC[-1]*2\"",
                "ss:Formula=\"=IF(RC[-1]&gt;0,&quot;a&amp;b&quot;,0)\"",
            );
        let model = parse(&xml, None, &mut |_, _, _, _| Ok(())).unwrap();
        assert_eq!(model.sheets[0].rows[0][0], "R&D <draft>");
        assert!(
            model.sheets[0].formulas["C2"].contains(r#">0,"a&b","#),
            "{}",
            model.sheets[0].formulas["C2"]
        );
    }

    #[test]
    fn spreadsheetml_converts_to_versioned_xlsx_without_changing_source() {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("Income Report.xls");
        let original = std::fs::read(fixture()).unwrap();
        std::fs::write(&source, &original).unwrap();
        let existing = source.with_extension("xlsx");
        std::fs::write(&existing, b"existing workbook").unwrap();
        let converted = convert_legacy_xls_to_xlsx(
            &directory.path().join("models"),
            &source,
            &SpreadsheetOperationContext::default(),
            |_| Ok(()),
        )
        .unwrap();
        assert_ne!(converted.path, existing);
        assert_eq!(std::fs::read(&source).unwrap(), original);
        assert_eq!(std::fs::read(&existing).unwrap(), b"existing workbook");
        let mut reopened = crate::spreadsheet::open_calamine_workbook(&converted.path).unwrap();
        let cells = reopened.worksheet_range("Income").unwrap();
        assert_eq!(cells.get_value((1, 0)), Some(&Data::String("00123".into())));
        assert_eq!(cells.get_value((1, 2)), Some(&Data::Float(2501.0)));
        assert_eq!(cells.get_value((1, 3)), Some(&Data::Bool(true)));
        let Some(Data::DateTime(date)) = cells.get_value((1, 4)) else {
            panic!("date cell lost its type");
        };
        assert_eq!(
            date.as_datetime().unwrap().to_string(),
            "2026-10-03 12:30:00"
        );
        assert_eq!(
            cells.get_value((1, 5)),
            Some(&Data::Error(calamine::CellErrorType::NA))
        );
        assert_eq!(cells.get_value((1, 6)), Some(&Data::String("#N/A".into())));
        assert_eq!(cells.get_value((3, 1)), Some(&Data::Float(1258.0)));
        assert_eq!(cells.get_value((3, 2)), Some(&Data::Bool(true)));
        assert_eq!(cells.get_value((3, 3)), Some(&Data::Bool(false)));
        assert_eq!(
            reopened.sheets_metadata()[1].visible,
            calamine::SheetVisible::Hidden
        );
        assert_eq!(
            reopened
                .worksheet_formula("Income")
                .unwrap()
                .get_value((1, 2)),
            Some(&"B2*2".into())
        );
        let imported = parse_spreadsheet_workbook_model(converted.path.to_str().unwrap()).unwrap();
        assert_eq!(
            imported.sheets[0].number_formats["E2"],
            "yyyy-mm-dd hh:mm:ss"
        );
    }

    #[test]
    fn spreadsheetml_refuses_unsafe_or_unsupported_xml_before_publication() {
        let valid = std::fs::read_to_string(fixture()).unwrap();
        for (xml, expected) in [
            (
                valid.replace(
                    "<Workbook ",
                    "<!DOCTYPE Workbook [<!ENTITY x SYSTEM 'file:///secret'>]><Workbook ",
                ),
                "DTD",
            ),
            (
                valid.replace(
                    "ss:Formula=\"=RC[-1]*2\"",
                    "ss:ArrayRange=\"R2C3:R3C3\" ss:Formula=\"=RC[-1]*2\"",
                ),
                "Array formulas",
            ),
            (
                valid.replace(
                    "<Table>",
                    "<Names><NamedRange ss:Name=\"Rate\" ss:RefersTo=\"=R1C1\"/></Names><Table>",
                ),
                "Named ranges",
            ),
            (
                valid.replace("ss:Index=\"4\"", "ss:Index=\"0\""),
                "worksheet bounds",
            ),
            (
                valid.replace("<Table>", "<Table ss:TopCell=\"5\">"),
                "Shifted XML tables",
            ),
            (
                valid.replace("=RC[-1]*2", "=SUM("),
                "Unsupported XML formula",
            ),
            (
                "<html><table><tr><td>not SpreadsheetML</td></tr></table></html>".into(),
                "Expected an Excel SpreadsheetML",
            ),
        ] {
            let error = parse(&xml, None, &mut |_, _, _, _| Ok(())).err().unwrap();
            assert!(error.contains(expected), "{error}");
        }
    }
}
