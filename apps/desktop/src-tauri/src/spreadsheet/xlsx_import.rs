//! Formula and number-format fidelity helpers for XLSX/XLSM import.
//!
//! Excel stores copied formulas compactly: the first cell contains a
//! `t="shared"` formula and the remaining cells contain only its shared
//! index. Calamine 0.24 exposes the master formula but leaves those follower
//! cells empty, which makes an importer mistake their cached results for
//! hard-coded values. This module reads the worksheet XML as the source of
//! truth and expands every shared follower with Excel's relative-reference
//! rules before the model is materialized.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use once_cell::sync::Lazy;
use quick_xml::events::attributes::Attribute;
use quick_xml::events::Event;
use quick_xml::Reader;
use regex::Regex;

use crate::sheet_core::array_ranges::{ArrayRange, DisjointArrayRanges};
use crate::spreadsheet::a1::{column_label_one_based, parse_cell_ref};
use crate::spreadsheet::operation::{SpreadsheetOperationContext, SpreadsheetOperationPhase};
use crate::spreadsheet::ops::{
    CompatibilityImportReason, NativeChartOmission, SheetVisibility, SpreadsheetBorderEdge,
    SpreadsheetBorders, SpreadsheetCellStyle, SpreadsheetChartAxis, SpreadsheetChartDataLabels,
    SpreadsheetChartDateUnit, SpreadsheetChartKind, SpreadsheetChartLegend, SpreadsheetChartSeries,
    SpreadsheetChartSpec, SpreadsheetChartStyle, SpreadsheetChartTitleAlign,
    SpreadsheetImportWarning,
};
use crate::storage::spreadsheet_model::{
    SpreadsheetFreezePanes, SpreadsheetImportedChart, SpreadsheetModelStreamCell,
    SpreadsheetNamedRangeInput, SpreadsheetWorkbookFeatures,
};

pub(crate) type SheetFormulaMaps = BTreeMap<String, BTreeMap<String, String>>;
pub(crate) type SheetNumberFormatMaps = BTreeMap<String, BTreeMap<String, String>>;
pub(crate) type SheetCellStyleMaps = BTreeMap<String, BTreeMap<String, SpreadsheetCellStyle>>;

/// XLSX metadata consumed by the full Workbench import. The package is opened
/// once and each worksheet entry is decompressed once; formulas, formats,
/// display styles, panes, and chart wiring are projected from that same
/// bounded sheet buffer before it is released. This replaces four complete
/// package walks (and four copies of every worksheet XML stream).
#[derive(Debug, Default)]
pub(crate) struct XlsxImportMetadata {
    pub formula_maps: SheetFormulaMaps,
    pub number_format_maps: SheetNumberFormatMaps,
    pub cell_style_maps: SheetCellStyleMaps,
    /// Inline strings with CDATA are omitted by Calamine 0.24. Retain only
    /// these exceptional cells for the compatibility importer's overlay.
    pub inline_string_overrides: BTreeMap<String, BTreeMap<String, String>>,
    pub workbook_features: SpreadsheetWorkbookFeatures,
    /// Per-sheet state from `workbook.xml`, including `veryHidden`.
    pub sheet_visibility: BTreeMap<String, SheetVisibility>,
    /// Typed fidelity limits discovered while reading native chart parts.
    pub import_warnings: Vec<SpreadsheetImportWarning>,
}

/// Reusable, bounded plan for the streaming XLSX/XLSM path. Workbook and
/// style catalogues are small; worksheet cell XML and shared-string payloads
/// are never retained in this value.
#[derive(Debug)]
pub(crate) struct XlsxStreamPlan {
    pub date_system: super::date_system::WorkbookDateSystem,
    sheets: Vec<XlsxStreamSheet>,
    number_formats: Vec<Option<String>>,
    display_styles: Vec<SpreadsheetCellStyle>,
    pub workbook_features: SpreadsheetWorkbookFeatures,
    /// Typed fidelity warnings collected while planning. Retained into the
    /// model's import metadata by the file importer; never console-only.
    pub import_warnings: Vec<SpreadsheetImportWarning>,
}

#[derive(Debug)]
struct XlsxStreamSheet {
    name: String,
    part_name: String,
    visibility: SheetVisibility,
}

impl XlsxStreamPlan {
    pub fn sheet_names(&self) -> impl Iterator<Item = &str> {
        self.sheets.iter().map(|sheet| sheet.name.as_str())
    }

    /// Per-sheet visibility in plan order, parallel to `sheet_names()`.
    pub fn sheet_visibilities(&self) -> Vec<(String, SheetVisibility)> {
        self.sheets
            .iter()
            .map(|sheet| (sheet.name.clone(), sheet.visibility))
            .collect()
    }

    pub fn has_glasswork_metadata_sheets(&self) -> bool {
        self.sheet_names().any(is_glasswork_metadata_sheet)
    }

    pub fn remove_glasswork_metadata_sheets(&mut self) {
        self.sheets.retain(|sheet| {
            !sheet.name.trim().eq_ignore_ascii_case("GlassWork Sources")
                && !sheet
                    .name
                    .trim()
                    .eq_ignore_ascii_case("GlassWork Model Metadata")
        });
    }
}

/// Read workbook structure, styles, panes, widths, names, and chart wiring
/// without retaining worksheet cell maps. This is the small first pass that
/// lets storage create its normalized sheet catalogue before cells stream.
pub(crate) fn plan_xlsx_stream(
    path: &Path,
    context: &SpreadsheetOperationContext,
) -> Result<XlsxStreamPlan, String> {
    context
        .report(
            SpreadsheetOperationPhase::Opening,
            None,
            None,
            "Opening the workbook package",
        )
        .map_err(|error| error.to_string())?;
    let mut archive = super::package_budget::open_package(path, context)?;

    let workbook_xml = crate::ooxml::zip_text_optional(&mut archive, "xl/workbook.xml")?
        .ok_or("GW-IMPORT-XLSX-MISSING-WORKBOOK: The package is missing xl/workbook.xml.")?;
    let date_system = super::date_system::parse(&workbook_xml).map_err(|e| e.to_string())?;
    date_system.require_supported().map_err(|e| e.to_string())?;
    let relationships_xml = crate::ooxml::zip_text(&mut archive, "xl/_rels/workbook.xml.rels")?;
    let relationship_targets = parse_relationship_targets(&relationships_xml)?;
    let workbook_sheets = parse_workbook_sheets(&workbook_xml)?;
    let sheet_names = workbook_sheets
        .iter()
        .map(|(name, _, _)| name.clone())
        .collect::<Vec<_>>();
    let named_ranges = parse_workbook_named_ranges(&workbook_xml, &sheet_names)?;
    let theme = read_ooxml_theme(&mut archive)?;
    let styles_xml = match archive.by_name("xl/styles.xml") {
        Ok(mut file) => {
            let mut xml = String::new();
            file.read_to_string(&mut xml)
                .map_err(|error| format!("Could not read xl/styles.xml: {error}"))?;
            Some(xml)
        }
        Err(zip::result::ZipError::FileNotFound) => None,
        Err(error) => return Err(format!("Could not open xl/styles.xml: {error}")),
    };
    let number_formats = styles_xml
        .as_deref()
        .map(parse_cell_xf_number_formats)
        .transpose()?
        .unwrap_or_default();
    let display_styles = styles_xml
        .as_deref()
        .map(|xml| parse_cell_xf_styles(xml, &theme))
        .transpose()?
        .unwrap_or_default();
    let mut plan = XlsxStreamPlan {
        date_system,
        sheets: Vec::with_capacity(workbook_sheets.len()),
        number_formats,
        display_styles,
        workbook_features: SpreadsheetWorkbookFeatures {
            named_ranges,
            ..SpreadsheetWorkbookFeatures::default()
        },
        import_warnings: Vec::new(),
    };
    let sheet_count = workbook_sheets.len();
    for (sheet_index, (sheet_name, relationship_id, visibility)) in
        workbook_sheets.into_iter().enumerate()
    {
        context
            .report(
                SpreadsheetOperationPhase::Parsing,
                Some(sheet_index as u64),
                Some(sheet_count as u64),
                format!("Reading workbook structure: {sheet_name}"),
            )
            .map_err(|error| error.to_string())?;
        let target = relationship_targets.get(&relationship_id).ok_or_else(|| {
            format!("Worksheet '{sheet_name}' references missing relationship '{relationship_id}'")
        })?;
        let part_name = resolve_workbook_target(target)?;
        let structure = {
            let file = archive
                .by_name(&part_name)
                .map_err(|error| format!("Could not open worksheet '{sheet_name}': {error}"))?;
            inspect_streamed_worksheet(BufReader::new(file), context)
                .map_err(|error| format!("Could not read worksheet '{sheet_name}': {error}"))?
        };
        if !structure.array_formula_ranges.is_empty() {
            plan.workbook_features
                .array_formula_ranges
                .insert(sheet_name.clone(), structure.array_formula_ranges);
        }
        if structure.data_table_formula_count > 0 {
            plan.import_warnings
                .push(SpreadsheetImportWarning::UncalculatedDataTables {
                    sheet: sheet_name.clone(),
                    formula_count: structure.data_table_formula_count,
                });
        }
        if let Some(panes) = structure.freeze_panes {
            plan.workbook_features
                .freeze_panes
                .insert(sheet_name.clone(), panes);
        }
        if !structure.column_widths.is_empty() {
            plan.workbook_features
                .column_widths
                .insert(sheet_name.clone(), structure.column_widths);
        }
        if let Some(drawing_id) = structure.drawing_id {
            match read_worksheet_charts_for_drawing(
                &mut archive,
                &sheet_name,
                &part_name,
                &drawing_id,
                &theme,
            ) {
                Ok((mut charts, warnings)) => {
                    plan.workbook_features.charts.append(&mut charts);
                    plan.import_warnings.extend(warnings);
                }
                Err(error) => {
                    // Console log stays for operators; the typed warning is
                    // the durable fidelity record, retained in the model's
                    // import metadata by the file importer.
                    tracing::warn!(
                        target: "spreadsheet",
                        "skipping unreadable native charts on worksheet {sheet_name}: {error}"
                    );
                    plan.import_warnings
                        .push(SpreadsheetImportWarning::UnreadableNativeCharts {
                            sheet: sheet_name.clone(),
                            error: error.to_string(),
                        });
                }
            }
        }
        plan.sheets.push(XlsxStreamSheet {
            name: sheet_name,
            part_name,
            visibility,
        });
    }
    Ok(plan)
}

#[derive(Default)]
struct StreamedWorksheetStructure {
    freeze_panes: Option<SpreadsheetFreezePanes>,
    column_widths: Vec<(u32, u32)>,
    drawing_id: Option<String>,
    data_table_formula_count: usize,
    array_formula_ranges: Vec<String>,
}

fn inspect_streamed_worksheet(
    input: impl std::io::BufRead,
    context: &SpreadsheetOperationContext,
) -> Result<StreamedWorksheetStructure, String> {
    let mut reader = Reader::from_reader(input);
    let mut buffer = Vec::new();
    let mut result = StreamedWorksheetStructure::default();
    let mut events = 0usize;
    let mut position = WorksheetPosition::default();
    let mut current_cell = None::<String>;
    let mut array_ranges = Vec::new();
    loop {
        match reader
            .read_event_into(&mut buffer)
            .map_err(|error| error.to_string())?
        {
            Event::Start(element) if element.local_name().as_ref() == b"row" => {
                position.start_row(&element)?;
            }
            Event::Empty(element) if element.local_name().as_ref() == b"row" => {
                position.start_row(&element)?;
                position.end_row();
            }
            Event::End(element) if element.local_name().as_ref() == b"row" => {
                position.end_row();
            }
            Event::Start(element) if element.local_name().as_ref() == b"c" => {
                current_cell = Some(position.cell_attributes(&element)?.0);
            }
            Event::Empty(element) if element.local_name().as_ref() == b"c" => {
                position.cell_attributes(&element)?;
            }
            Event::End(element) if element.local_name().as_ref() == b"c" => {
                current_cell = None;
            }
            Event::Start(element) | Event::Empty(element) if is_data_table_formula(&element)? => {
                result.data_table_formula_count += 1;
            }
            Event::Start(element) | Event::Empty(element) if is_array_formula(&element)? => {
                array_ranges.push(declared_array_range(&element, current_cell.as_deref())?);
                // An array formula is a formula cell: the caller's limit on
                // those bounds the declarations held here.
                context
                    .check_formula_cells(array_ranges.len() as u64)
                    .map_err(|error| error.to_string())?;
            }
            Event::Start(element) | Event::Empty(element)
                if element.local_name().as_ref() == b"col" =>
            {
                collect_column_widths(&element, &mut result.column_widths)?;
            }
            Event::Start(element) | Event::Empty(element)
                if element.local_name().as_ref() == b"pane" && result.freeze_panes.is_none() =>
            {
                result.freeze_panes = freeze_panes_from_element(&element)?;
            }
            Event::Start(element) | Event::Empty(element)
                if element.local_name().as_ref() == b"drawing" && result.drawing_id.is_none() =>
            {
                result.drawing_id = attribute_named(&element, b"r:id")?;
            }
            Event::Eof => break,
            _ => {}
        }
        events += 1;
        if events.is_multiple_of(4_096) {
            context.checkpoint().map_err(|error| error.to_string())?;
        }
        buffer.clear();
    }
    result.array_formula_ranges = multi_cell_array_ranges(array_ranges)?;
    Ok(result)
}

/// Stream every occupied worksheet cell into the caller's bounded sink.
pub(crate) fn stream_xlsx_cells(
    path: &Path,
    plan: &XlsxStreamPlan,
    context: &SpreadsheetOperationContext,
    emit: &mut dyn FnMut(SpreadsheetModelStreamCell) -> Result<(), String>,
) -> Result<(), String> {
    let mut archive = super::package_budget::open_package(path, context)?;
    let mut shared_strings = SharedStringStore::read_from_archive(&mut archive, context)?;
    let sheet_count = plan.sheets.len();
    for (sheet_index, sheet) in plan.sheets.iter().enumerate() {
        context
            .report(
                SpreadsheetOperationPhase::Importing,
                Some(sheet_index as u64),
                Some(sheet_count as u64),
                format!("Importing cell values: {}", sheet.name),
            )
            .map_err(|error| error.to_string())?;
        let file = archive
            .by_name(&sheet.part_name)
            .map_err(|error| format!("Could not open worksheet '{}': {error}", sheet.name))?;
        stream_worksheet_cells(
            BufReader::new(file),
            sheet_index,
            plan,
            &mut shared_strings,
            context,
            emit,
        )?;
    }
    Ok(())
}

/// The text of one ST_Xstring `<t>` element, decoded when it closes: Excel
/// writes a carriage return as `_x000D_` and literal escape-shaped text with
/// its underscore as `_x005F_`. Each run decodes on its own, so two runs
/// never join into an escape neither holds.
#[derive(Default)]
pub(super) struct RunText {
    open: Option<String>,
}

impl RunText {
    pub(super) fn open(&mut self) {
        self.open = Some(String::new());
    }

    pub(super) fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// Add a text, reference, or CDATA event; outside a `<t>` it adds nothing.
    pub(super) fn push(&mut self, event: &Event<'_>) -> Result<(), String> {
        let Some(text) = self.open.as_mut() else {
            return Ok(());
        };
        match event {
            Event::CData(data) => text.push_str(&String::from_utf8_lossy(data.as_ref())),
            event => {
                text.push_str(&crate::ooxml::event_text(event).map_err(|error| error.to_string())?)
            }
        }
        Ok(())
    }

    pub(super) fn close_into(&mut self, out: &mut String) {
        if let Some(text) = self.open.take() {
            out.push_str(&crate::ooxml::unescape_xstring(&text));
        }
    }
}

/// The text the import reads from one string item (a shared `<si>` or an
/// inline `<is>`): its runs' `<t>` texts, decoded, without phonetic runs.
/// Second, the same text with its `_xHHHH_` escapes left as written, which
/// is what an import before 2026-10 stored.
pub(super) fn string_item_texts(xml: &str) -> Result<(String, String), String> {
    let mut reader = Reader::from_str(xml);
    let (mut decoded, mut undecoded) = (String::new(), String::new());
    let mut text = RunText::default();
    let mut in_phonetic = false;
    loop {
        match reader.read_event().map_err(|error| error.to_string())? {
            Event::Start(element) if element.local_name().as_ref() == b"rPh" => in_phonetic = true,
            Event::End(element) if element.local_name().as_ref() == b"rPh" => in_phonetic = false,
            Event::Start(element) if element.local_name().as_ref() == b"t" && !in_phonetic => {
                text.open();
            }
            event @ (Event::Text(_) | Event::GeneralRef(_) | Event::CData(_)) if text.is_open() => {
                text.push(&event)?;
            }
            Event::End(element) if element.local_name().as_ref() == b"t" => {
                if let Some(run) = text.open.take() {
                    decoded.push_str(&crate::ooxml::unescape_xstring(&run));
                    undecoded.push_str(&run);
                }
            }
            Event::Eof => return Ok((decoded, undecoded)),
            _ => {}
        }
    }
}

pub(super) struct SharedStringStore {
    path: PathBuf,
    file: std::fs::File,
    offsets: Vec<u64>,
}

impl SharedStringStore {
    pub(super) fn read_from_archive(
        archive: &mut zip::ZipArchive<std::fs::File>,
        context: &SpreadsheetOperationContext,
    ) -> Result<Self, String> {
        let path = std::env::temp_dir().join(format!(
            "glasswork-shared-strings-{}.bin",
            uuid::Uuid::new_v4().simple()
        ));
        let file = OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&path)
            .map_err(|error| format!("Could not create shared-string spool: {error}"))?;
        let mut store = Self {
            path,
            file,
            offsets: Vec::new(),
        };
        let source = match archive.by_name("xl/sharedStrings.xml") {
            Ok(file) => file,
            Err(zip::result::ZipError::FileNotFound) => return Ok(store),
            Err(error) => return Err(format!("Could not open shared strings: {error}")),
        };
        let mut reader = Reader::from_reader(BufReader::new(source));
        let mut buffer = Vec::new();
        let mut current = None::<String>;
        let mut text = RunText::default();
        let mut in_phonetic = false;
        loop {
            match reader
                .read_event_into(&mut buffer)
                .map_err(|error| format!("Could not parse shared strings: {error}"))?
            {
                Event::Start(element) if element.local_name().as_ref() == b"si" => {
                    current = Some(String::new());
                }
                Event::Start(element) if element.local_name().as_ref() == b"rPh" => {
                    in_phonetic = true;
                }
                Event::End(element) if element.local_name().as_ref() == b"rPh" => {
                    in_phonetic = false;
                }
                Event::Start(element) if element.local_name().as_ref() == b"t" && !in_phonetic => {
                    text.open();
                }
                event @ (Event::Text(_) | Event::GeneralRef(_) | Event::CData(_))
                    if text.is_open() =>
                {
                    text.push(&event)?;
                }
                Event::End(element) if element.local_name().as_ref() == b"t" => {
                    if let Some(current) = current.as_mut() {
                        text.close_into(current);
                    }
                }
                Event::End(element) if element.local_name().as_ref() == b"si" => {
                    store.push(current.take().unwrap_or_default())?;
                    if store.offsets.len().is_multiple_of(4_096) {
                        context.checkpoint().map_err(|error| error.to_string())?;
                    }
                }
                Event::Eof => break,
                _ => {}
            }
            buffer.clear();
        }
        Ok(store)
    }

    fn push(&mut self, value: String) -> Result<(), String> {
        let offset = self
            .file
            .seek(SeekFrom::End(0))
            .map_err(|error| format!("Could not seek shared-string spool: {error}"))?;
        self.offsets.push(offset);
        let bytes = value.as_bytes();
        let length = u64::try_from(bytes.len())
            .map_err(|_| "Shared string is too large to spool.".to_string())?;
        self.file
            .write_all(&length.to_le_bytes())
            .and_then(|_| self.file.write_all(bytes))
            .map_err(|error| format!("Could not write shared-string spool: {error}"))
    }

    pub(super) fn get(&mut self, index: usize) -> Result<String, String> {
        let offset = *self
            .offsets
            .get(index)
            .ok_or_else(|| format!("Worksheet references missing shared string {index}"))?;
        self.file
            .seek(SeekFrom::Start(offset))
            .map_err(|error| format!("Could not seek shared-string spool: {error}"))?;
        let mut length = [0u8; 8];
        self.file
            .read_exact(&mut length)
            .map_err(|error| format!("Could not read shared-string length: {error}"))?;
        let length = usize::try_from(u64::from_le_bytes(length))
            .map_err(|_| "Shared string length exceeds this platform.".to_string())?;
        let mut bytes = vec![0u8; length];
        self.file
            .read_exact(&mut bytes)
            .map_err(|error| format!("Could not read shared string: {error}"))?;
        String::from_utf8(bytes).map_err(|error| format!("Shared string is not UTF-8: {error}"))
    }
}

impl Drop for SharedStringStore {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

struct StreamedCell {
    cell_ref: String,
    row: usize,
    column: usize,
    value_type: Option<String>,
    style_index: Option<usize>,
    cached_value: String,
    inline_value: String,
    formula: Option<RawFormula>,
}

/// Resolves the optional OOXML row/cell coordinates into explicit A1
/// addresses. Excel normally writes both `row@r` and `c@r`, but the schema
/// permits either to be omitted; in that case position is implied by XML
/// order. Every worksheet projection uses this tracker so values, formulas,
/// formats, and styles cannot disagree about an implicit cell's address.
#[derive(Debug, Default)]
pub(super) struct WorksheetPosition {
    current_row: Option<usize>,
    last_row: usize,
    next_column: usize,
}

impl WorksheetPosition {
    pub(super) fn start_row(
        &mut self,
        element: &quick_xml::events::BytesStart<'_>,
    ) -> Result<usize, String> {
        let row = attribute_named(element, b"r")?
            .map(|value| {
                value
                    .parse::<usize>()
                    .map_err(|error| format!("Invalid worksheet row index '{value}': {error}"))
            })
            .transpose()?
            .unwrap_or_else(|| self.last_row.saturating_add(1));
        if row == 0 {
            return Err("Worksheet row indexes are 1-based.".to_string());
        }
        self.current_row = Some(row);
        self.last_row = row;
        self.next_column = 1;
        Ok(row)
    }

    pub(super) fn end_row(&mut self) {
        self.current_row = None;
        self.next_column = 1;
    }

    pub(super) fn cell_attributes(
        &mut self,
        element: &quick_xml::events::BytesStart<'_>,
    ) -> Result<(String, Option<usize>), String> {
        let cell_ref = match attribute_named(element, b"r")? {
            Some(cell_ref) => cell_ref.replace('$', "").to_ascii_uppercase(),
            None => {
                let row = self.current_row.ok_or_else(|| {
                    "Worksheet cell without an explicit reference must be inside a row.".to_string()
                })?;
                format!("{}{row}", column_label_one_based(self.next_column.max(1)))
            }
        };
        let (column, _) = parse_cell_ref(&cell_ref)
            .ok_or_else(|| format!("Invalid worksheet cell reference '{cell_ref}'"))?;
        self.next_column = column.saturating_add(1);
        let style_index = attribute_named(element, b"s")?
            .map(|value| {
                value
                    .parse::<usize>()
                    .map_err(|error| format!("Invalid cell style index: {error}"))
            })
            .transpose()?;
        Ok((cell_ref, style_index))
    }
}

fn streamed_cell_from_element(
    element: &quick_xml::events::BytesStart<'_>,
    position: &mut WorksheetPosition,
) -> Result<StreamedCell, String> {
    let (cell_ref, style_index) = position.cell_attributes(element)?;
    let (column, row) = parse_cell_ref(&cell_ref)
        .ok_or_else(|| format!("Invalid worksheet cell reference '{cell_ref}'"))?;
    Ok(StreamedCell {
        cell_ref,
        row,
        column,
        value_type: attribute_named(element, b"t")?,
        style_index,
        cached_value: String::new(),
        inline_value: String::new(),
        formula: None,
    })
}

fn stream_worksheet_cells(
    input: impl std::io::BufRead,
    sheet_index: usize,
    plan: &XlsxStreamPlan,
    shared_strings: &mut SharedStringStore,
    context: &SpreadsheetOperationContext,
    emit: &mut dyn FnMut(SpreadsheetModelStreamCell) -> Result<(), String>,
) -> Result<(), String> {
    let mut reader = Reader::from_reader(input);
    let mut buffer = Vec::new();
    let mut current_cell = None::<StreamedCell>;
    let mut current_formula = None::<RawFormula>;
    let mut shared_masters = HashMap::<String, SharedFormulaMaster>::new();
    let mut in_value = false;
    let mut inline_text = RunText::default();
    let mut in_phonetic = false;
    let mut visited_cells = 0usize;
    let mut position = WorksheetPosition::default();
    loop {
        match reader
            .read_event_into(&mut buffer)
            .map_err(|error| error.to_string())?
        {
            Event::Start(element) if element.local_name().as_ref() == b"row" => {
                position.start_row(&element)?;
            }
            Event::Empty(element) if element.local_name().as_ref() == b"row" => {
                position.start_row(&element)?;
                position.end_row();
            }
            Event::Start(element) if element.local_name().as_ref() == b"c" => {
                current_cell = Some(streamed_cell_from_element(&element, &mut position)?);
            }
            Event::Empty(element) if element.local_name().as_ref() == b"c" => {
                let cell = streamed_cell_from_element(&element, &mut position)?;
                emit_streamed_cell(
                    cell,
                    sheet_index,
                    plan,
                    shared_strings,
                    &mut shared_masters,
                    emit,
                )?;
                visited_cells += 1;
            }
            Event::Start(element) if element.local_name().as_ref() == b"f" => {
                let cell = current_cell
                    .as_ref()
                    .ok_or("Worksheet formula has no cell reference")?;
                let (formula_type, shared_index) = formula_attributes(&element)?;
                current_formula = Some(RawFormula {
                    cell: cell.cell_ref.clone(),
                    formula_type,
                    shared_index,
                    text: String::new(),
                });
            }
            Event::Empty(element) if element.local_name().as_ref() == b"f" => {
                let cell = current_cell
                    .as_ref()
                    .ok_or("Worksheet formula has no cell reference")?;
                let (formula_type, shared_index) = formula_attributes(&element)?;
                current_cell.as_mut().expect("checked above").formula = Some(RawFormula {
                    cell: cell.cell_ref.clone(),
                    formula_type,
                    shared_index,
                    text: String::new(),
                });
            }
            Event::Start(element) if element.local_name().as_ref() == b"v" => {
                in_value = true;
            }
            Event::Start(element) if element.local_name().as_ref() == b"rPh" => {
                in_phonetic = true;
            }
            Event::End(element) if element.local_name().as_ref() == b"rPh" => {
                in_phonetic = false;
            }
            Event::Start(element)
                if element.local_name().as_ref() == b"t"
                    && !in_phonetic
                    && current_cell.is_some() =>
            {
                inline_text.open();
            }
            event @ (Event::Text(_) | Event::GeneralRef(_)) if current_formula.is_some() => {
                current_formula
                    .as_mut()
                    .expect("checked above")
                    .text
                    .push_str(
                        &crate::ooxml::event_text(&event).map_err(|error| error.to_string())?,
                    );
            }
            Event::CData(text) if current_formula.is_some() => {
                current_formula
                    .as_mut()
                    .expect("checked above")
                    .text
                    .push_str(&String::from_utf8_lossy(text.as_ref()));
            }
            event @ (Event::Text(_) | Event::GeneralRef(_))
                if in_value && current_cell.is_some() =>
            {
                current_cell
                    .as_mut()
                    .expect("checked above")
                    .cached_value
                    .push_str(
                        &crate::ooxml::event_text(&event).map_err(|error| error.to_string())?,
                    );
            }
            event @ (Event::Text(_) | Event::GeneralRef(_) | Event::CData(_))
                if inline_text.is_open() =>
            {
                inline_text.push(&event)?;
            }
            Event::End(element) if element.local_name().as_ref() == b"f" => {
                if let Some(formula) = current_formula.take() {
                    current_cell.as_mut().expect("formula cell exists").formula = Some(formula);
                }
            }
            Event::End(element) if element.local_name().as_ref() == b"v" => {
                in_value = false;
            }
            Event::End(element) if element.local_name().as_ref() == b"t" => {
                if let Some(cell) = current_cell.as_mut() {
                    inline_text.close_into(&mut cell.inline_value);
                }
            }
            Event::End(element) if element.local_name().as_ref() == b"c" => {
                if let Some(cell) = current_cell.take() {
                    emit_streamed_cell(
                        cell,
                        sheet_index,
                        plan,
                        shared_strings,
                        &mut shared_masters,
                        emit,
                    )?;
                    visited_cells += 1;
                    if visited_cells.is_multiple_of(1_024) {
                        context.checkpoint().map_err(|error| error.to_string())?;
                    }
                }
            }
            Event::End(element) if element.local_name().as_ref() == b"row" => {
                position.end_row();
            }
            Event::Eof => break,
            _ => {}
        }
        buffer.clear();
    }
    Ok(())
}

fn emit_streamed_cell(
    cell: StreamedCell,
    sheet_index: usize,
    plan: &XlsxStreamPlan,
    shared_strings: &mut SharedStringStore,
    shared_masters: &mut HashMap<String, SharedFormulaMaster>,
    emit: &mut dyn FnMut(SpreadsheetModelStreamCell) -> Result<(), String>,
) -> Result<(), String> {
    let formula = match cell.formula {
        Some(raw) if raw.formula_type.as_deref() == Some("shared") => {
            let shared_index = raw
                .shared_index
                .as_deref()
                .ok_or_else(|| format!("Shared formula {} has no shared index", raw.cell))?;
            let formula = if raw.text.trim().is_empty() {
                let master = shared_masters.get(shared_index).ok_or_else(|| {
                    format!(
                        "Shared formula follower {} references missing master {}",
                        raw.cell, shared_index
                    )
                })?;
                shift_shared_formula(&master.text, &master.cell, &raw.cell)?
            } else {
                let text = raw.text.trim().to_string();
                shared_masters.insert(
                    shared_index.to_string(),
                    SharedFormulaMaster {
                        cell: raw.cell,
                        text: text.clone(),
                    },
                );
                text
            };
            Some(normalize_import_formula(&formula))
        }
        Some(raw) if !raw.text.trim().is_empty() => Some(normalize_import_formula(&raw.text)),
        _ => None,
    };
    let display = match cell.value_type.as_deref() {
        Some("s") if !cell.cached_value.trim().is_empty() => {
            let index = cell.cached_value.trim().parse::<usize>().map_err(|error| {
                format!("Invalid shared-string index in {}: {error}", cell.cell_ref)
            })?;
            shared_strings.get(index)?
        }
        Some("inlineStr") => cell.inline_value,
        Some("b") => match cell.cached_value.trim() {
            "1" => "TRUE".to_string(),
            "0" => "FALSE".to_string(),
            other => other.to_string(),
        },
        // A cached `<v>` is ST_Xstring too: a formula's text result with a
        // control character arrives as `_x000B_`.
        _ => crate::ooxml::unescape_xstring(&cell.cached_value).into_owned(),
    };
    let value_json = xlsx_value_json(cell.value_type.as_deref(), &display, &cell.cell_ref)?;
    // Error-looking strings remain text; only the source's explicit t="e"
    // identifies an error (including cached formula errors).
    let value_type = value_json.as_ref().map(|value| {
        if cell.value_type.as_deref() == Some("e") {
            "e".to_string()
        } else {
            crate::storage::spreadsheet_grid::value_type_of_json(value).to_string()
        }
    });
    let number_format = cell
        .style_index
        .and_then(|index| plan.number_formats.get(index))
        .cloned()
        .flatten();
    let style = cell
        .style_index
        .and_then(|index| plan.display_styles.get(index))
        .cloned()
        .filter(|style| !style.is_unstyled());
    emit(SpreadsheetModelStreamCell {
        sheet_index,
        row: cell.row,
        column: cell.column,
        display_value: (!display.is_empty()).then_some(display),
        value_json,
        value_type,
        formula,
        number_format,
        style,
    })
}

/// OOXML leaves ordinary numbers untyped (`t` absent or `t="n"`). Keep
/// their scalar type at the import boundary so SQL, calculation, and a
/// later export all observe a number rather than numeric-looking text.
fn xlsx_value_json(
    value_type: Option<&str>,
    display: &str,
    cell_ref: &str,
) -> Result<Option<serde_json::Value>, String> {
    if display.is_empty() {
        return Ok((value_type == Some("str")).then(|| serde_json::Value::String(String::new())));
    }
    match value_type {
        Some("b") => Ok(Some(serde_json::Value::Bool(display == "TRUE"))),
        None | Some("n") => display
            .parse::<serde_json::Number>()
            .map(serde_json::Value::Number)
            .map(Some)
            .map_err(|error| format!("Invalid numeric value in {cell_ref}: {error}")),
        // Shared, inline, formula-string, ISO-date, and error cells retain
        // their literal text; number formats carry Excel date semantics.
        _ => Ok(Some(serde_json::Value::String(display.to_string()))),
    }
}

fn normalize_import_formula(formula: &str) -> String {
    let formula = formula.trim();
    if formula.starts_with('=') {
        formula.to_string()
    } else {
        format!("={formula}")
    }
}

#[cfg(test)]
pub(crate) fn read_xlsx_import_metadata(path: &Path) -> Result<XlsxImportMetadata, String> {
    read_xlsx_import_metadata_with_progress(path, |_, _, _| Ok(()))
}

/// Whether a sheet is one of the hidden sheets GlassWork exports carry
/// beside the user's own.
fn is_glasswork_metadata_sheet(name: &str) -> bool {
    let name = name.trim();
    name.eq_ignore_ascii_case("GlassWork Sources")
        || name.eq_ignore_ascii_case("GlassWork Model Metadata")
}

pub(crate) fn read_xlsx_import_metadata_with_progress(
    path: &Path,
    mut on_sheet: impl FnMut(usize, usize, &str) -> Result<(), String>,
) -> Result<XlsxImportMetadata, String> {
    let mut archive =
        super::package_budget::open_package(path, &SpreadsheetOperationContext::default())?;
    let workbook_xml = crate::ooxml::zip_text(&mut archive, "xl/workbook.xml")?;
    let relationships_xml = crate::ooxml::zip_text(&mut archive, "xl/_rels/workbook.xml.rels")?;
    let relationship_targets = parse_relationship_targets(&relationships_xml)?;
    let sheets = parse_workbook_sheets(&workbook_xml)?;
    let sheet_names = sheets
        .iter()
        .map(|(name, _, _)| name.clone())
        .collect::<Vec<_>>();
    let named_ranges = parse_workbook_named_ranges(&workbook_xml, &sheet_names)?;
    let theme = read_ooxml_theme(&mut archive)?;
    let styles_xml = match archive.by_name("xl/styles.xml") {
        Ok(mut file) => {
            let mut xml = String::new();
            file.read_to_string(&mut xml)
                .map_err(|error| format!("Could not read xl/styles.xml: {error}"))?;
            Some(xml)
        }
        Err(zip::result::ZipError::FileNotFound) => None,
        Err(error) => return Err(format!("Could not open xl/styles.xml: {error}")),
    };
    let format_styles = styles_xml
        .as_deref()
        .map(parse_cell_xf_number_formats)
        .transpose()?
        .unwrap_or_default();
    let display_styles = styles_xml
        .as_deref()
        .map(|xml| parse_cell_xf_styles(xml, &theme))
        .transpose()?
        .unwrap_or_default();

    let mut result = XlsxImportMetadata {
        workbook_features: SpreadsheetWorkbookFeatures {
            named_ranges,
            ..SpreadsheetWorkbookFeatures::default()
        },
        ..XlsxImportMetadata::default()
    };
    // The one workbook the streaming importer hands to this reader (see
    // `import_xlsx`): the import says so, and why.
    if sheet_names
        .iter()
        .any(|name| is_glasswork_metadata_sheet(name))
        && super::xlsx_manifest::read_xlsx_manifest(path)
            .map_err(|error| format!("Could not read GlassWork spreadsheet manifest: {error}"))?
            .is_none()
    {
        result
            .import_warnings
            .push(SpreadsheetImportWarning::CompatibilityImport {
                reason: CompatibilityImportReason::GlassWorkSheetsWithoutManifest {},
            });
    }
    let sheet_count = sheets.len();
    for (sheet_index, (sheet_name, relationship_id, visibility)) in sheets.into_iter().enumerate() {
        on_sheet(sheet_index, sheet_count, &sheet_name)?;
        result
            .sheet_visibility
            .insert(sheet_name.clone(), visibility);
        let target = relationship_targets.get(&relationship_id).ok_or_else(|| {
            format!("Worksheet '{sheet_name}' references missing relationship '{relationship_id}'")
        })?;
        let part_name = resolve_workbook_target(target)?;
        let worksheet_xml = crate::ooxml::zip_text(&mut archive, &part_name)?;
        // One event pass extracts every cell-scoped worksheet feature.
        // Large data sheets used to pay four complete quick-xml scans here
        // (formulas, number formats, display styles, then frozen panes).
        let metadata = parse_worksheet_metadata(
            &worksheet_xml,
            styles_xml.is_some().then_some(format_styles.as_slice()),
            styles_xml.is_some().then_some(display_styles.as_slice()),
        )
        .map_err(|error| {
            format!("Could not read workbook details from worksheet '{sheet_name}': {error}")
        })?;
        result
            .formula_maps
            .insert(sheet_name.clone(), metadata.formulas.all);
        result
            .number_format_maps
            .insert(sheet_name.clone(), metadata.number_formats);
        result
            .cell_style_maps
            .insert(sheet_name.clone(), metadata.cell_styles);
        if !metadata.inline_string_overrides.is_empty() {
            result
                .inline_string_overrides
                .insert(sheet_name.clone(), metadata.inline_string_overrides);
        }
        if let Some(panes) = metadata.freeze_panes {
            result
                .workbook_features
                .freeze_panes
                .insert(sheet_name.clone(), panes);
        }
        if !metadata.array_formula_ranges.is_empty() {
            result
                .workbook_features
                .array_formula_ranges
                .insert(sheet_name.clone(), metadata.array_formula_ranges.clone());
        }
        if !metadata.column_widths.is_empty() {
            result
                .workbook_features
                .column_widths
                .insert(sheet_name.clone(), metadata.column_widths);
        }
        match read_worksheet_charts_with_warnings(
            &mut archive,
            &sheet_name,
            &part_name,
            &worksheet_xml,
            &theme,
        ) {
            Ok((mut charts, warnings)) => {
                result.workbook_features.charts.append(&mut charts);
                result.import_warnings.extend(warnings);
            }
            Err(error) => {
                tracing::warn!(
                    target: "spreadsheet",
                    "skipping unreadable native charts on worksheet {sheet_name}: {error}"
                );
                result
                    .import_warnings
                    .push(SpreadsheetImportWarning::UnreadableNativeCharts {
                        sheet: sheet_name.clone(),
                        error,
                    });
            }
        }
    }
    Ok(result)
}

#[derive(Debug, Default)]
struct WorksheetFormulaMaps {
    all: BTreeMap<String, String>,
    shared_followers: BTreeMap<String, String>,
}

#[derive(Debug, Default)]
struct WorksheetMetadata {
    formulas: WorksheetFormulaMaps,
    number_formats: BTreeMap<String, String>,
    cell_styles: BTreeMap<String, SpreadsheetCellStyle>,
    inline_string_overrides: BTreeMap<String, String>,
    freeze_panes: Option<SpreadsheetFreezePanes>,
    /// (1-based column, engine pixels) from the worksheet's <cols> block.
    column_widths: Vec<(u32, u32)>,
    array_formula_ranges: Vec<String>,
}

#[derive(Debug)]
struct RawFormula {
    cell: String,
    formula_type: Option<String>,
    shared_index: Option<String>,
    text: String,
}

#[derive(Debug)]
struct SharedFormulaMaster {
    cell: String,
    text: String,
}

fn freeze_panes_from_element(
    element: &quick_xml::events::BytesStart<'_>,
) -> Result<Option<SpreadsheetFreezePanes>, String> {
    let mut state = None;
    let mut frozen_rows = 0usize;
    let mut frozen_columns = 0usize;
    for attribute in element.attributes() {
        let attribute = attribute.map_err(|error| error.to_string())?;
        match attribute.key.as_ref() {
            b"state" => state = Some(attribute_value(&attribute)?),
            b"ySplit" => {
                frozen_rows = attribute_value(&attribute)?
                    .parse::<f64>()
                    .map_err(|error| format!("Invalid frozen row split: {error}"))?
                    .max(0.0) as usize
            }
            b"xSplit" => {
                frozen_columns = attribute_value(&attribute)?
                    .parse::<f64>()
                    .map_err(|error| format!("Invalid frozen column split: {error}"))?
                    .max(0.0) as usize
            }
            _ => {}
        }
    }
    let frozen = state
        .as_deref()
        .is_some_and(|value| matches!(value, "frozen" | "frozenSplit"));
    Ok(
        (frozen && (frozen_rows > 0 || frozen_columns > 0)).then_some(SpreadsheetFreezePanes {
            frozen_rows,
            frozen_columns,
        }),
    )
}

/// Project every metadata aspect carried by one worksheet `<c>` element.
/// Both ordinary and self-closing cells use this path so style-index
/// validation and sparse-row behavior cannot drift.
fn project_worksheet_cell_metadata(
    element: &quick_xml::events::BytesStart<'_>,
    position: &mut WorksheetPosition,
    number_format_styles: Option<&[Option<String>]>,
    display_styles: Option<&[SpreadsheetCellStyle]>,
    metadata: &mut WorksheetMetadata,
) -> Result<Option<String>, String> {
    let (cell_ref, style_index) = position.cell_attributes(element)?;
    if let (Some(styles), Some(index)) = (number_format_styles, style_index) {
        let format = styles.get(index).ok_or_else(|| {
            format!("Cell {cell_ref} references missing cellXfs style index {index}")
        })?;
        if let Some(format) = format {
            metadata
                .number_formats
                .insert(cell_ref.clone(), format.clone());
        }
    }
    if let (Some(styles), Some(index)) = (display_styles, style_index) {
        let style = styles.get(index).ok_or_else(|| {
            format!("Cell {cell_ref} references missing cellXfs style index {index}")
        })?;
        if !style.is_unstyled() {
            metadata.cell_styles.insert(cell_ref.clone(), style.clone());
        }
    }
    Ok(Some(cell_ref))
}

/// Parse the worksheet XML once and fan the event stream into the four
/// import projections that share the same `<c>` / `<pane>` structure.
fn parse_worksheet_metadata(
    xml: &str,
    number_format_styles: Option<&[Option<String>]>,
    display_styles: Option<&[SpreadsheetCellStyle]>,
) -> Result<WorksheetMetadata, String> {
    let mut reader = Reader::from_str(xml);
    let mut current_cell = None;
    let mut current_formula: Option<RawFormula> = None;
    let mut raw_formulas = Vec::new();
    let mut metadata = WorksheetMetadata::default();
    let mut array_ranges = Vec::new();
    let mut position = WorksheetPosition::default();

    let mut inline_string = None::<(String, bool)>;
    let mut inline_text = RunText::default();
    let mut in_phonetic = false;

    loop {
        match reader.read_event().map_err(|error| error.to_string())? {
            Event::Start(element) if element.local_name().as_ref() == b"row" => {
                position.start_row(&element)?;
            }
            Event::Empty(element) if element.local_name().as_ref() == b"row" => {
                position.start_row(&element)?;
                position.end_row();
            }
            Event::Start(element) | Event::Empty(element)
                if element.local_name().as_ref() == b"col" =>
            {
                collect_column_widths(&element, &mut metadata.column_widths)?;
            }
            Event::Start(element) if element.local_name().as_ref() == b"c" => {
                inline_string = (attribute_named(&element, b"t")?.as_deref() == Some("inlineStr"))
                    .then(|| (String::new(), false));
                current_cell = project_worksheet_cell_metadata(
                    &element,
                    &mut position,
                    number_format_styles,
                    display_styles,
                    &mut metadata,
                )?;
            }
            Event::Empty(element) if element.local_name().as_ref() == b"c" => {
                project_worksheet_cell_metadata(
                    &element,
                    &mut position,
                    number_format_styles,
                    display_styles,
                    &mut metadata,
                )?;
            }
            Event::End(element) if element.local_name().as_ref() == b"c" => {
                if let Some((text, true)) = inline_string.take() {
                    if let Some(cell) = current_cell.as_ref() {
                        metadata.inline_string_overrides.insert(cell.clone(), text);
                    }
                }
                current_cell = None;
            }
            Event::Start(element) if element.local_name().as_ref() == b"rPh" => {
                in_phonetic = true;
            }
            Event::End(element) if element.local_name().as_ref() == b"rPh" => {
                in_phonetic = false;
            }
            Event::Start(element)
                if element.local_name().as_ref() == b"t"
                    && !in_phonetic
                    && inline_string.is_some() =>
            {
                inline_text.open();
            }
            Event::End(element) if element.local_name().as_ref() == b"t" => {
                if let Some((value, _)) = inline_string.as_mut() {
                    inline_text.close_into(value);
                }
            }
            event @ (Event::Text(_) | Event::GeneralRef(_)) if inline_text.is_open() => {
                inline_text.push(&event)?;
            }
            event @ Event::CData(_) if inline_text.is_open() => {
                inline_text.push(&event)?;
                if let Some((_, has_cdata)) = inline_string.as_mut() {
                    *has_cdata = true;
                }
            }
            Event::End(element) if element.local_name().as_ref() == b"row" => {
                position.end_row();
            }
            Event::Start(element) if element.local_name().as_ref() == b"f" => {
                let cell = current_cell
                    .clone()
                    .ok_or("Worksheet formula has no cell reference")?;
                if is_array_formula(&element)? {
                    array_ranges.push(declared_array_range(&element, Some(&cell))?);
                }
                let (formula_type, shared_index) = formula_attributes(&element)?;
                current_formula = Some(RawFormula {
                    cell,
                    formula_type,
                    shared_index,
                    text: String::new(),
                });
            }
            Event::Empty(element) if element.local_name().as_ref() == b"f" => {
                let cell = current_cell
                    .clone()
                    .ok_or("Worksheet formula has no cell reference")?;
                if is_array_formula(&element)? {
                    array_ranges.push(declared_array_range(&element, Some(&cell))?);
                }
                let (formula_type, shared_index) = formula_attributes(&element)?;
                raw_formulas.push(RawFormula {
                    cell,
                    formula_type,
                    shared_index,
                    text: String::new(),
                });
            }
            event @ (Event::Text(_) | Event::GeneralRef(_)) if current_formula.is_some() => {
                current_formula
                    .as_mut()
                    .expect("checked above")
                    .text
                    .push_str(
                        &crate::ooxml::event_text(&event).map_err(|error| error.to_string())?,
                    );
            }
            Event::CData(text) if current_formula.is_some() => {
                current_formula
                    .as_mut()
                    .expect("checked above")
                    .text
                    .push_str(&String::from_utf8_lossy(text.as_ref()));
            }
            Event::End(element) if element.local_name().as_ref() == b"f" => {
                if let Some(formula) = current_formula.take() {
                    raw_formulas.push(formula);
                }
            }
            Event::Start(element) | Event::Empty(element)
                if element.local_name().as_ref() == b"pane" && metadata.freeze_panes.is_none() =>
            {
                metadata.freeze_panes = freeze_panes_from_element(&element)?;
            }
            Event::Eof => break,
            _ => {}
        }
    }
    metadata.formulas = resolve_raw_formulas(raw_formulas)?;
    metadata.array_formula_ranges = multi_cell_array_ranges(array_ranges)?;
    Ok(metadata)
}

#[derive(Debug, Clone, Default)]
struct ParsedFont {
    bold: bool,
    italic: bool,
    underline: bool,
    color: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct ParsedFill {
    solid: bool,
    color: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct ParsedXf {
    font_id: usize,
    fill_id: usize,
    border_id: usize,
    align_h: Option<String>,
    align_v: Option<String>,
}

/// Excel's name characters, as the body of a regex character class:
/// Unicode letters, combining marks (Thai vowel and tone marks, the
/// Devanagari virama, an NFD diaeresis), and digits, plus `_` and `.`, and
/// the word-joining punctuation Unicode calls MidLetter (`·` in
/// `Col·lecció`, `״` in `דו״ח`, `：`, `‧`; the ASCII colon is excluded, as
/// sheet names cannot hold one). The ONE definition: unquoted sheet
/// qualifiers ([`SHEET_QUALIFIER`]) and the identifier boundary
/// ([`is_name_character`]) are both built from it, so they cannot disagree
/// about where a name ends.
macro_rules! name_characters {
    () => {
        r"\p{L}\p{M}\p{N}_.\x{B7}\x{387}\x{55F}\x{5F4}\x{2027}\x{FE13}\x{FE55}\x{FF1A}"
    };
}

/// An unquoted sheet name: name characters only. Excel quotes a name that
/// starts with a digit, but LibreOffice writes `2024_Budget!` and `1st!`
/// unquoted, and only a qualifier is followed by `!`.
macro_rules! unquoted_sheet_name {
    () => {
        concat!(r"[", name_characters!(), "]+")
    };
}

/// A sheet qualifier with its `!`: a quoted name, or an unquoted one by
/// Excel's rule (`Übersicht!`, `売上!`, `ข้อมูล!`), either of which may be a
/// 3D span `First:Last` (`Jan:Mar!`, `'Jan 1:Mar 1'!`). Sheet names cannot
/// contain `:`, so a colon inside a qualifier always separates a span's ends.
const SHEET_QUALIFIER: &str = concat!(
    r"(?:'(?:[^']|'')+'|",
    unquoted_sheet_name!(),
    "(?::",
    unquoted_sheet_name!(),
    ")?)!"
);

/// One name character outside ASCII; ASCII takes the fast path in
/// [`is_name_character`].
static NAME_CHARACTER: Lazy<Regex> = Lazy::new(|| {
    Regex::new(concat!("^[", name_characters!(), "]$")).expect("name character regex")
});

/// A1 cell/range reference with optional sheet qualifiers. The scanner
/// applies identifier and string-literal boundaries around this expression;
/// keeping those checks outside the regex makes quoted formulas lossless.
static A1_REFERENCE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(&format!(
        r"^(?P<sheet1>{SHEET_QUALIFIER})?(?P<col_abs1>\$?)(?P<col1>[A-Za-z]{{1,3}})(?P<row_abs1>\$?)(?P<row1>[0-9]+)(?::(?P<sheet2>{SHEET_QUALIFIER})?(?P<col_abs2>\$?)(?P<col2>[A-Za-z]{{1,3}})(?P<row_abs2>\$?)(?P<row2>[0-9]+))?"
    ))
    .expect("A1 reference regex")
});

/// Whole-row and whole-column ranges (`A:A`, `$A:$C`, `5:5`, `$5:$7`),
/// optionally sheet-qualified, with each endpoint captured. Tried only
/// where `A1_REFERENCE` found no reference, so the two never claim the same
/// text.
static WHOLE_AXIS_REFERENCE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(&format!(
        r"^(?P<sheet>{SHEET_QUALIFIER})?(?:(?P<col_abs1>\$?)(?P<col1>[A-Za-z]{{1,3}}):(?P<col_abs2>\$?)(?P<col2>[A-Za-z]{{1,3}})|(?P<row_abs1>\$?)(?P<row1>[0-9]+):(?P<row_abs2>\$?)(?P<row2>[0-9]+))"
    ))
    .expect("whole row/column reference regex")
});

/// Read every formula-bearing worksheet from an XLSX/XLSM package. Normal
/// formulas are returned verbatim (with GlassWork's leading `=` contract);
/// shared followers are expanded from their master formula.
#[cfg(test)]
pub(crate) fn read_xlsx_formula_maps(path: &Path) -> Result<SheetFormulaMaps, String> {
    read_xlsx_formula_maps_by_kind(path, |formulas| formulas.all)
}

/// Read only formulas stored as empty shared followers. This deliberately
/// narrow view powers the legacy-import repair on session hydration: models
/// created before shared-formula expansion can recover the formulas Calamine
/// omitted without treating every source formula as authority over later
/// Workbench edits.
pub(crate) fn read_xlsx_shared_formula_maps(path: &Path) -> Result<SheetFormulaMaps, String> {
    read_xlsx_formula_maps_by_kind(path, |formulas| formulas.shared_followers)
}

/// Resolve the OOXML number-format chain for every explicitly styled cell:
/// custom/built-in numFmt ids -> cellXfs style indexes -> worksheet `c@s`.
/// The returned values are Excel format codes understood by the calculation
/// engine and export surgery. General/unformatted cells are intentionally
/// absent.
pub(crate) fn read_xlsx_number_format_maps(path: &Path) -> Result<SheetNumberFormatMaps, String> {
    let mut archive =
        super::package_budget::open_package(path, &SpreadsheetOperationContext::default())?;
    let workbook_xml = crate::ooxml::zip_text(&mut archive, "xl/workbook.xml")?;
    let relationships_xml = crate::ooxml::zip_text(&mut archive, "xl/_rels/workbook.xml.rels")?;
    let relationship_targets = parse_relationship_targets(&relationships_xml)?;
    let sheets = parse_workbook_sheets(&workbook_xml)?;
    let styles_xml = match archive.by_name("xl/styles.xml") {
        Ok(mut file) => {
            let mut xml = String::new();
            file.read_to_string(&mut xml)
                .map_err(|error| format!("Could not read xl/styles.xml: {error}"))?;
            Some(xml)
        }
        Err(zip::result::ZipError::FileNotFound) => None,
        Err(error) => return Err(format!("Could not open xl/styles.xml: {error}")),
    };
    let Some(styles_xml) = styles_xml else {
        return Ok(sheets
            .into_iter()
            .map(|(name, _, _)| (name, BTreeMap::new()))
            .collect());
    };
    let style_formats = parse_cell_xf_number_formats(&styles_xml)?;
    let mut result = BTreeMap::new();

    for (sheet_name, relationship_id, _) in sheets {
        let target = relationship_targets.get(&relationship_id).ok_or_else(|| {
            format!("Worksheet '{sheet_name}' references missing relationship '{relationship_id}'")
        })?;
        let part_name = resolve_workbook_target(target)?;
        let worksheet_xml = crate::ooxml::zip_text(&mut archive, &part_name)?;
        let formats =
            parse_worksheet_number_formats(&worksheet_xml, &style_formats).map_err(|error| {
                format!("Could not read number formats from worksheet '{sheet_name}': {error}")
            })?;
        result.insert(sheet_name, formats);
    }
    Ok(result)
}

/// Read workbook-level names and worksheet frozen-pane settings from the
/// package wiring. These features belong to the model's file layer, not to
/// cell values, so Calamine does not expose enough information for a
/// lossless import.
pub(crate) fn read_xlsx_workbook_features(
    path: &Path,
) -> Result<SpreadsheetWorkbookFeatures, String> {
    let mut archive =
        super::package_budget::open_package(path, &SpreadsheetOperationContext::default())?;
    let workbook_xml = crate::ooxml::zip_text(&mut archive, "xl/workbook.xml")?;
    let relationships_xml = crate::ooxml::zip_text(&mut archive, "xl/_rels/workbook.xml.rels")?;
    let relationship_targets = parse_relationship_targets(&relationships_xml)?;
    let sheets = parse_workbook_sheets(&workbook_xml)?;
    let sheet_names = sheets
        .iter()
        .map(|(name, _, _)| name.clone())
        .collect::<Vec<_>>();
    let named_ranges = parse_workbook_named_ranges(&workbook_xml, &sheet_names)?;
    let theme = read_ooxml_theme(&mut archive)?;
    let mut freeze_panes = BTreeMap::new();
    let mut charts = Vec::new();
    let mut column_widths = BTreeMap::new();

    for (sheet_name, relationship_id, _) in sheets {
        let target = relationship_targets.get(&relationship_id).ok_or_else(|| {
            format!("Worksheet '{sheet_name}' references missing relationship '{relationship_id}'")
        })?;
        let part_name = resolve_workbook_target(target)?;
        let worksheet_xml = crate::ooxml::zip_text(&mut archive, &part_name)?;
        if let Some(panes) = parse_worksheet_freeze_panes(&worksheet_xml)? {
            freeze_panes.insert(sheet_name.clone(), panes);
        }
        let widths = parse_worksheet_column_widths(&worksheet_xml)?;
        if !widths.is_empty() {
            column_widths.insert(sheet_name.clone(), widths);
        }
        match read_worksheet_charts(
            &mut archive,
            &sheet_name,
            &part_name,
            &worksheet_xml,
            &theme,
        ) {
            Ok(mut imported) => charts.append(&mut imported),
            Err(error) => tracing::warn!(
                target: "spreadsheet",
                "skipping unreadable native charts on worksheet {sheet_name}: {error}"
            ),
        }
    }
    Ok(SpreadsheetWorkbookFeatures {
        freeze_panes,
        named_ranges,
        charts,
        column_widths,
        // This refresh reads features a user can change in GlassWork; which
        // cells an array formula owns is the calculation's to say after import.
        array_formula_ranges: BTreeMap::new(),
    })
}

/// Standalone `<cols>` scan for callers outside the single-pass metadata
/// reader (feature refresh paths).
fn parse_worksheet_column_widths(xml: &str) -> Result<Vec<(u32, u32)>, String> {
    let mut reader = Reader::from_str(xml);
    let mut widths = Vec::new();
    loop {
        match reader.read_event().map_err(|error| error.to_string())? {
            Event::Start(element) | Event::Empty(element)
                if element.local_name().as_ref() == b"col" =>
            {
                collect_column_widths(&element, &mut widths)?;
            }
            // <cols> precedes <sheetData>; stop before scanning cell data.
            Event::Start(element) if element.local_name().as_ref() == b"sheetData" => break,
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(widths)
}

#[derive(Debug, Clone, Default)]
struct XmlNode {
    name: String,
    attributes: HashMap<String, String>,
    text: String,
    children: Vec<XmlNode>,
}

impl XmlNode {
    fn child(&self, name: &str) -> Option<&XmlNode> {
        self.children.iter().find(|child| child.name == name)
    }

    fn descendants_named<'a>(&'a self, name: &str, output: &mut Vec<&'a XmlNode>) {
        for child in &self.children {
            if child.name == name {
                output.push(child);
            }
            child.descendants_named(name, output);
        }
    }

    fn descendant(&self, name: &str) -> Option<&XmlNode> {
        self.children.iter().find_map(|child| {
            (child.name == name)
                .then_some(child)
                .or_else(|| child.descendant(name))
        })
    }

    fn path(&self, names: &[&str]) -> Option<&XmlNode> {
        names.iter().try_fold(self, |node, name| node.child(name))
    }
}

fn parse_xml_tree(xml: &str) -> Result<XmlNode, String> {
    let mut reader = Reader::from_str(xml);
    let mut stack = vec![XmlNode {
        name: "root".to_string(),
        ..Default::default()
    }];
    loop {
        match reader.read_event().map_err(|error| error.to_string())? {
            Event::Start(element) => {
                stack.push(xml_node_from_element(&element)?);
            }
            Event::Empty(element) => {
                let node = xml_node_from_element(&element)?;
                stack
                    .last_mut()
                    .ok_or("XML tree lost its root")?
                    .children
                    .push(node);
            }
            event @ (Event::Text(_) | Event::GeneralRef(_)) => {
                let value = crate::ooxml::event_text(&event).map_err(|error| error.to_string())?;
                stack
                    .last_mut()
                    .ok_or("XML tree lost its root")?
                    .text
                    .push_str(&value);
            }
            Event::End(_) => {
                if stack.len() <= 1 {
                    return Err("XML ended without a matching start element".to_string());
                }
                let node = stack.pop().expect("checked XML stack length");
                stack.last_mut().expect("root remains").children.push(node);
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if stack.len() != 1 {
        return Err("XML contains unclosed elements".to_string());
    }
    Ok(stack.pop().expect("one XML root"))
}

fn xml_node_from_element(element: &quick_xml::events::BytesStart<'_>) -> Result<XmlNode, String> {
    let mut attributes = HashMap::new();
    for attribute in element.attributes() {
        let attribute = attribute.map_err(|error| error.to_string())?;
        attributes.insert(
            String::from_utf8_lossy(attribute.key.as_ref()).into_owned(),
            attribute_value(&attribute)?,
        );
    }
    Ok(XmlNode {
        name: String::from_utf8_lossy(element.local_name().as_ref()).into_owned(),
        attributes,
        text: String::new(),
        children: Vec::new(),
    })
}

fn read_worksheet_charts(
    archive: &mut zip::ZipArchive<std::fs::File>,
    sheet_name: &str,
    worksheet_part: &str,
    worksheet_xml: &str,
    theme: &OoxmlTheme,
) -> Result<Vec<SpreadsheetImportedChart>, String> {
    read_worksheet_charts_with_warnings(archive, sheet_name, worksheet_part, worksheet_xml, theme)
        .map(|(charts, _)| charts)
}

fn read_worksheet_charts_with_warnings(
    archive: &mut zip::ZipArchive<std::fs::File>,
    sheet_name: &str,
    worksheet_part: &str,
    worksheet_xml: &str,
    theme: &OoxmlTheme,
) -> Result<(Vec<SpreadsheetImportedChart>, Vec<SpreadsheetImportWarning>), String> {
    let worksheet = parse_xml_tree(worksheet_xml)?;
    let Some(drawing_id) = worksheet
        .descendant("drawing")
        .and_then(|node| node.attributes.get("r:id"))
    else {
        return Ok((Vec::new(), Vec::new()));
    };
    read_worksheet_charts_for_drawing(archive, sheet_name, worksheet_part, drawing_id, theme)
}

fn read_worksheet_charts_for_drawing(
    archive: &mut zip::ZipArchive<std::fs::File>,
    sheet_name: &str,
    worksheet_part: &str,
    drawing_id: &str,
    theme: &OoxmlTheme,
) -> Result<(Vec<SpreadsheetImportedChart>, Vec<SpreadsheetImportWarning>), String> {
    let worksheet_rels_part = relationships_part_name(worksheet_part)?;
    let Some(worksheet_rels_xml) = crate::ooxml::zip_text_optional(archive, &worksheet_rels_part)?
    else {
        return Ok((Vec::new(), Vec::new()));
    };
    let worksheet_targets = parse_relationship_targets(&worksheet_rels_xml)?;
    let Some(drawing_target) = worksheet_targets.get(drawing_id) else {
        return Ok((Vec::new(), Vec::new()));
    };
    let drawing_part = resolve_part_target(worksheet_part, drawing_target)?;
    let drawing_xml = crate::ooxml::zip_text(archive, &drawing_part)?;
    let drawing_rels_part = relationships_part_name(&drawing_part)?;
    let Some(drawing_rels_xml) = crate::ooxml::zip_text_optional(archive, &drawing_rels_part)?
    else {
        return Ok((Vec::new(), Vec::new()));
    };
    let chart_targets = parse_relationship_targets(&drawing_rels_xml)?;
    let drawing = parse_xml_tree(&drawing_xml)?;
    let mut anchors = Vec::new();
    drawing.descendants_named("twoCellAnchor", &mut anchors);
    drawing.descendants_named("oneCellAnchor", &mut anchors);
    let mut charts = Vec::new();
    let mut warnings = Vec::new();
    for anchor in anchors {
        let Some(chart_id) = anchor
            .descendant("chart")
            .and_then(|node| node.attributes.get("r:id"))
        else {
            continue;
        };
        let Some(target) = chart_targets.get(chart_id) else {
            continue;
        };
        let chart_part = resolve_part_target(&drawing_part, target)?;
        let chart_xml = crate::ooxml::zip_text(archive, &chart_part)?;
        let Some((spec, omitted)) = parse_native_chart_spec(&chart_xml, theme)? else {
            // Well-formed but unmodeled: a typed fidelity warning, not just
            // a log line. The caller retains it in the import metadata.
            tracing::warn!(
                target: "spreadsheet",
                "skipping unsupported native chart part {chart_part}"
            );
            warnings.push(SpreadsheetImportWarning::UnsupportedNativeChart {
                sheet: sheet_name.to_string(),
                chart_part,
            });
            continue;
        };
        if !omitted.is_empty() {
            warnings.push(SpreadsheetImportWarning::SimplifiedNativeChart {
                sheet: sheet_name.to_string(),
                chart_part: chart_part.clone(),
                omitted,
            });
        }
        let (anchor_cell, width_px, height_px) = drawing_chart_geometry(anchor)?;
        charts.push(SpreadsheetImportedChart {
            origin: Some(
                crate::storage::spreadsheet_model::SpreadsheetImportedChartOrigin {
                    chart_part,
                    drawing_part: drawing_part.clone(),
                    relationship_id: chart_id.clone(),
                },
            ),
            sheet_name: sheet_name.to_string(),
            anchor_cell,
            width_px,
            height_px,
            spec,
        });
    }
    Ok((charts, warnings))
}

pub(super) fn relationships_part_name(source_part: &str) -> Result<String, String> {
    let path = Path::new(source_part);
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("Invalid OOXML part name '{source_part}'"))?;
    let parent = path
        .parent()
        .ok_or_else(|| format!("OOXML part has no parent '{source_part}'"))?;
    Ok(parent
        .join("_rels")
        .join(format!("{file_name}.rels"))
        .to_string_lossy()
        .replace('\\', "/"))
}

pub(super) fn resolve_part_target(source_part: &str, target: &str) -> Result<String, String> {
    let base = if target.starts_with('/') {
        Path::new("").to_path_buf()
    } else {
        Path::new(source_part)
            .parent()
            .unwrap_or_else(|| Path::new(""))
            .to_path_buf()
    };
    let joined = base.join(target.trim_start_matches('/'));
    let mut components = Vec::new();
    for component in joined.components() {
        match component {
            std::path::Component::Normal(value) => components.push(value.to_owned()),
            std::path::Component::ParentDir => {
                if components.pop().is_none() {
                    return Err(format!("OOXML relationship escapes the package: {target}"));
                }
            }
            std::path::Component::CurDir => {}
            _ => return Err(format!("Invalid OOXML relationship target: {target}")),
        }
    }
    Ok(components
        .into_iter()
        .collect::<std::path::PathBuf>()
        .to_string_lossy()
        .replace('\\', "/"))
}

fn drawing_chart_geometry(anchor: &XmlNode) -> Result<(String, f64, f64), String> {
    const EMUS_PER_PIXEL: f64 = 9_525.0;
    const DEFAULT_COLUMN_PX: f64 = 64.0;
    const DEFAULT_ROW_PX: f64 = 20.0;
    let from = anchor
        .child("from")
        .ok_or("Chart drawing anchor has no from marker")?;
    let col = xml_i32(from, "col")?.max(0);
    let row = xml_i32(from, "row")?.max(0);
    let from_col_off = xml_i64_optional(from, "colOff").unwrap_or(0);
    let from_row_off = xml_i64_optional(from, "rowOff").unwrap_or(0);
    let (width, height) = if let Some(to) = anchor.child("to") {
        let to_col = xml_i32(to, "col")?.max(col + 1);
        let to_row = xml_i32(to, "row")?.max(row + 1);
        let to_col_off = xml_i64_optional(to, "colOff").unwrap_or(0);
        let to_row_off = xml_i64_optional(to, "rowOff").unwrap_or(0);
        (
            ((to_col - col) as f64 * DEFAULT_COLUMN_PX
                + (to_col_off - from_col_off) as f64 / EMUS_PER_PIXEL)
                .max(1.0),
            ((to_row - row) as f64 * DEFAULT_ROW_PX
                + (to_row_off - from_row_off) as f64 / EMUS_PER_PIXEL)
                .max(1.0),
        )
    } else if let Some(ext) = anchor.child("ext") {
        (
            ext.attributes
                .get("cx")
                .and_then(|value| value.parse::<f64>().ok())
                .map(|value| value / EMUS_PER_PIXEL)
                .unwrap_or(480.0),
            ext.attributes
                .get("cy")
                .and_then(|value| value.parse::<f64>().ok())
                .map(|value| value / EMUS_PER_PIXEL)
                .unwrap_or(300.0),
        )
    } else {
        (480.0, 300.0)
    };
    Ok((
        format!("{}{}", column_label_one_based(col as usize + 1), row + 1),
        width,
        height,
    ))
}

fn xml_i32(node: &XmlNode, child: &str) -> Result<i32, String> {
    node.child(child)
        .and_then(|value| value.text.trim().parse::<i32>().ok())
        .ok_or_else(|| format!("Chart drawing marker has no numeric {child}"))
}

fn xml_i64_optional(node: &XmlNode, child: &str) -> Option<i64> {
    node.child(child)
        .and_then(|value| value.text.trim().parse::<i64>().ok())
}

/// The modeled chart, and every feature of the source chart it is drawn
/// without. `None` means nothing in the plot area is modeled.
fn parse_native_chart_spec(
    xml: &str,
    theme: &OoxmlTheme,
) -> Result<Option<(SpreadsheetChartSpec, Vec<NativeChartOmission>)>, String> {
    let root = parse_xml_tree(xml)?;
    let Some(plot_area) = root.descendant("plotArea") else {
        return Ok(None);
    };
    let chart_nodes = plot_area
        .children
        .iter()
        .filter(|node| native_chart_kind(node).is_some())
        .collect::<Vec<_>>();
    if chart_nodes.is_empty() {
        return Ok(None);
    }
    let mut omitted = plot_area
        .children
        .iter()
        .filter(|node| node.name.ends_with("Chart") && native_chart_kind(node).is_none())
        .map(|node| NativeChartOmission::PlotType {
            element: node.name.clone(),
        })
        .collect::<Vec<_>>();
    if plots_use_two_value_axes(&chart_nodes) {
        omitted.push(NativeChartOmission::SecondaryAxis {});
    }
    let (mut literal_series, mut trendlines, mut error_bars) = (0, false, false);
    let combo = chart_nodes.len() > 1;
    let primary_kind = native_chart_kind(chart_nodes[0]).expect("filtered chart kind");
    let kind = if combo {
        SpreadsheetChartKind::Combo
    } else {
        grouped_chart_kind(chart_nodes[0], primary_kind)
    };
    let mut categories = None;
    let mut series = Vec::new();
    let mut line_markers = None;
    for chart_node in chart_nodes {
        let line_on_combo = combo && chart_node.name == "lineChart";
        let chart_data_labels = parse_chart_data_labels(chart_node);
        for source in chart_node.children.iter().filter(|node| node.name == "ser") {
            if chart_node.name == "lineChart" {
                let series_has_markers = source
                    .path(&["marker", "symbol"])
                    .and_then(|symbol| symbol.attributes.get("val"))
                    .is_some_and(|symbol| symbol != "none");
                line_markers = Some(line_markers.unwrap_or(false) || series_has_markers);
            }
            let values = if chart_node.name == "scatterChart" {
                chart_reference(source.path(&["yVal"]))
            } else {
                chart_reference(source.path(&["val"]))
            };
            let Some(values) = values else {
                literal_series += 1;
                continue;
            };
            trendlines |= source.child("trendline").is_some();
            error_bars |= source.child("errBars").is_some();
            let source_categories = if chart_node.name == "scatterChart" {
                chart_reference(source.path(&["xVal"]))
            } else {
                chart_reference(source.path(&["cat"]))
            };
            if categories.is_none() {
                categories = source_categories;
            }
            let name = source
                .path(&["tx", "strRef", "f"])
                .map(|node| node.text.trim().to_string())
                .filter(|value| !value.is_empty())
                .or_else(|| {
                    source
                        .path(&["tx", "v"])
                        .map(|node| node.text.trim().to_string())
                        .filter(|value| !value.is_empty())
                });
            let color = source
                .path(&["spPr", "ln", "solidFill"])
                .or_else(|| source.path(&["spPr", "solidFill"]))
                .and_then(|fill| chart_color(fill, theme));
            // OOXML permits a series-local dLbls override. It is more
            // specific than the chart-wide definition and is where Excel
            // stores selected labels in several common editing flows.
            let data_labels = parse_chart_data_labels(source).or_else(|| chart_data_labels.clone());
            series.push(SpreadsheetChartSeries {
                name,
                values,
                secondary_axis: false,
                line_on_combo,
                color,
                point_colors: None,
                data_labels,
                waterfall_role: None,
            });
        }
    }
    if series.is_empty() {
        return Ok(None);
    }
    if literal_series > 0 {
        omitted.push(NativeChartOmission::SeriesWithoutCellRange {
            count: literal_series,
        });
    }
    if trendlines {
        omitted.push(NativeChartOmission::Trendlines {});
    }
    if error_bars {
        omitted.push(NativeChartOmission::ErrorBars {});
    }
    omitted.sort();
    omitted.dedup();
    let title = root.descendant("title").and_then(chart_title_text);
    let legend = match root
        .descendant("legendPos")
        .and_then(|node| node.attributes.get("val"))
        .map(String::as_str)
    {
        Some("t") => Some(SpreadsheetChartLegend::Top),
        Some("r") | Some("l") => Some(SpreadsheetChartLegend::Right),
        Some("b") => Some(SpreadsheetChartLegend::Bottom),
        _ => None,
    };
    let x_axis_node = plot_area
        .children
        .iter()
        .find(|node| matches!(node.name.as_str(), "dateAx" | "catAx"));
    let y_axis_node = plot_area.children.iter().find(|node| node.name == "valAx");
    let x_axis = x_axis_node.map(|node| parse_chart_axis(node, node.name == "dateAx", theme));
    let y_axis = y_axis_node.map(|node| parse_chart_axis(node, false, theme));
    let title_color = root
        .descendant("title")
        .and_then(|title| title.descendant("solidFill"))
        .and_then(|fill| chart_color(fill, theme));
    let gridlines = y_axis_node.map(|axis| axis.child("majorGridlines").is_some());
    let style =
        (title_color.is_some() || title.is_some() || gridlines.is_some() || line_markers.is_some())
            .then_some(SpreadsheetChartStyle {
                palette: None,
                gridlines,
                title_color,
                // Native Excel titles are centered in their chart frame unless
                // their text body says otherwise. Our former start default was
                // an importer invention, not workbook data.
                title_align: title.as_ref().map(|_| SpreadsheetChartTitleAlign::Center),
                line_markers,
            });
    let spec = SpreadsheetChartSpec {
        kind,
        placement: None,
        sparkline: None,
        title,
        categories,
        series,
        x_axis,
        y_axis,
        y2_axis: None,
        legend,
        style,
    };
    Ok(Some((spec, omitted)))
}

/// Each plot names the axes it is drawn against. Two plots that name
/// different ones put one of them on a secondary axis, which the model's
/// imported series never use.
fn plots_use_two_value_axes(plots: &[&XmlNode]) -> bool {
    let axes = |plot: &XmlNode| {
        let mut ids = plot
            .children
            .iter()
            .filter(|node| node.name == "axId")
            .filter_map(|node| node.attributes.get("val").cloned())
            .collect::<Vec<_>>();
        ids.sort();
        ids
    };
    let mut seen = plots
        .iter()
        .map(|plot| axes(plot))
        .filter(|ids| !ids.is_empty());
    let first = seen.next();
    seen.any(|ids| Some(&ids) != first.as_ref())
}

fn parse_chart_axis(node: &XmlNode, date_axis: bool, theme: &OoxmlTheme) -> SpreadsheetChartAxis {
    let number = |name: &str| {
        node.path(&["scaling", name])
            .and_then(|value| value.attributes.get("val"))
            .and_then(|value| value.parse::<f64>().ok())
    };
    SpreadsheetChartAxis {
        label: node.descendant("title").and_then(chart_title_text),
        num_format: node
            .child("numFmt")
            .and_then(|value| value.attributes.get("formatCode"))
            .cloned(),
        min: number("min"),
        max: number("max"),
        date_axis,
        major_unit: node
            .child("majorUnit")
            .and_then(|value| value.attributes.get("val"))
            .and_then(|value| value.parse::<f64>().ok()),
        major_time_unit: node
            .child("majorTimeUnit")
            .or_else(|| node.child("baseTimeUnit"))
            .and_then(chart_date_unit),
        font_color: node
            .path(&["txPr"])
            .and_then(|text| text.descendant("solidFill"))
            .and_then(|fill| chart_color(fill, theme)),
        font_bold: node.path(&["txPr"]).and_then(chart_text_bold),
    }
}

fn chart_date_unit(node: &XmlNode) -> Option<SpreadsheetChartDateUnit> {
    match node.attributes.get("val")?.as_str() {
        "days" => Some(SpreadsheetChartDateUnit::Days),
        "months" => Some(SpreadsheetChartDateUnit::Months),
        "years" => Some(SpreadsheetChartDateUnit::Years),
        _ => None,
    }
}

/// Axis tick text can take its weight from a paragraph default or an
/// explicit run. Return `None` when the workbook is silent so authored and
/// native charts keep their established renderer defaults.
fn chart_text_bold(text: &XmlNode) -> Option<bool> {
    text.descendant("defRPr")
        .or_else(|| text.descendant("rPr"))
        .and_then(|properties| properties.attributes.get("b"))
        .and_then(|value| match value.as_str() {
            "1" | "true" => Some(true),
            "0" | "false" => Some(false),
            _ => None,
        })
}

fn parse_chart_data_labels(chart: &XmlNode) -> Option<SpreadsheetChartDataLabels> {
    let labels = chart.child("dLbls")?;
    let show = labels
        .child("showVal")
        .and_then(|node| node.attributes.get("val"))
        .is_some_and(|value| matches!(value.as_str(), "1" | "true"));
    let points = labels
        .children
        .iter()
        .filter(|node| node.name == "dLbl")
        .filter(|node| {
            node.child("showVal")
                .and_then(|value| value.attributes.get("val"))
                .is_none_or(|value| matches!(value.as_str(), "1" | "true"))
        })
        .filter_map(|node| {
            node.child("idx")
                .and_then(|value| value.attributes.get("val"))
                .and_then(|value| value.parse::<u32>().ok())
        })
        .collect::<Vec<_>>();
    let num_format = labels
        .child("numFmt")
        .and_then(|value| value.attributes.get("formatCode"))
        .cloned()
        .or_else(|| {
            labels
                .children
                .iter()
                .filter(|node| node.name == "dLbl")
                .find_map(|node| {
                    node.child("numFmt")
                        .and_then(|value| value.attributes.get("formatCode"))
                        .cloned()
                })
        });
    (show || !points.is_empty()).then_some(SpreadsheetChartDataLabels {
        show,
        num_format,
        points: (!points.is_empty()).then_some(points),
    })
}

fn chart_color(fill: &XmlNode, theme: &OoxmlTheme) -> Option<String> {
    if let Some(value) = fill
        .descendant("srgbClr")
        .and_then(|node| node.attributes.get("val"))
    {
        return normalized_hex_color(value);
    }
    let scheme = fill.descendant("schemeClr")?;
    let index = match scheme.attributes.get("val")?.as_str() {
        "lt1" => 0,
        "dk1" | "tx1" => 1,
        "lt2" => 2,
        "dk2" | "tx2" => 3,
        "accent1" => 4,
        "accent2" => 5,
        "accent3" => 6,
        "accent4" => 7,
        "accent5" => 8,
        "accent6" => 9,
        "hlink" => 10,
        "folHlink" => 11,
        _ => return None,
    };
    theme.colors.get(index).cloned()
}

fn native_chart_kind(node: &XmlNode) -> Option<SpreadsheetChartKind> {
    match node.name.as_str() {
        "barChart" => Some(
            if node
                .child("barDir")
                .and_then(|value| value.attributes.get("val"))
                .is_some_and(|value| value == "bar")
            {
                SpreadsheetChartKind::Bar
            } else {
                SpreadsheetChartKind::Column
            },
        ),
        "lineChart" => Some(SpreadsheetChartKind::Line),
        "areaChart" => Some(SpreadsheetChartKind::Area),
        "scatterChart" => Some(SpreadsheetChartKind::Scatter),
        "pieChart" => Some(SpreadsheetChartKind::Pie),
        "doughnutChart" => Some(SpreadsheetChartKind::Doughnut),
        _ => None,
    }
}

fn grouped_chart_kind(node: &XmlNode, kind: SpreadsheetChartKind) -> SpreadsheetChartKind {
    let grouping = node
        .child("grouping")
        .and_then(|value| value.attributes.get("val"))
        .map(String::as_str);
    match (kind, grouping) {
        (SpreadsheetChartKind::Column, Some("stacked")) => SpreadsheetChartKind::ColumnStacked,
        (SpreadsheetChartKind::Column, Some("percentStacked")) => {
            SpreadsheetChartKind::ColumnPercentStacked
        }
        (SpreadsheetChartKind::Bar, Some("stacked" | "percentStacked")) => {
            SpreadsheetChartKind::BarStacked
        }
        (SpreadsheetChartKind::Area, Some("stacked" | "percentStacked")) => {
            SpreadsheetChartKind::AreaStacked
        }
        _ => kind,
    }
}

fn chart_reference(node: Option<&XmlNode>) -> Option<String> {
    node.and_then(|node| {
        node.path(&["numRef", "f"])
            .or_else(|| node.path(&["strRef", "f"]))
            .map(|value| value.text.trim().to_string())
            .filter(|value| !value.is_empty())
    })
}

fn chart_title_text(title: &XmlNode) -> Option<String> {
    let mut texts = Vec::new();
    title.descendants_named("t", &mut texts);
    // Excel splits rich text at formatting boundaries and stores spaces at
    // the edges of those runs (often with xml:space="preserve"). Trimming
    // every run turns "75%" + " From" into "75%From". Only trim the final
    // composed value so internal authored whitespace survives.
    let joined = texts
        .iter()
        .map(|node| node.text.as_str())
        .collect::<String>();
    let joined = joined.trim();
    (!joined.is_empty())
        .then(|| joined.to_string())
        .or_else(|| {
            title
                .descendant("v")
                .map(|node| node.text.trim().to_string())
                .filter(|value| !value.is_empty())
        })
}

fn parse_worksheet_freeze_panes(xml: &str) -> Result<Option<SpreadsheetFreezePanes>, String> {
    let mut reader = Reader::from_str(xml);
    loop {
        match reader.read_event().map_err(|error| error.to_string())? {
            Event::Start(element) | Event::Empty(element)
                if element.local_name().as_ref() == b"pane" =>
            {
                let mut state = None;
                let mut frozen_rows = 0usize;
                let mut frozen_columns = 0usize;
                for attribute in element.attributes() {
                    let attribute = attribute.map_err(|error| error.to_string())?;
                    match attribute.key.as_ref() {
                        b"state" => state = Some(attribute_value(&attribute)?),
                        b"ySplit" => {
                            frozen_rows = attribute_value(&attribute)?
                                .parse::<f64>()
                                .map_err(|error| format!("Invalid frozen row split: {error}"))?
                                .max(0.0) as usize
                        }
                        b"xSplit" => {
                            frozen_columns = attribute_value(&attribute)?
                                .parse::<f64>()
                                .map_err(|error| format!("Invalid frozen column split: {error}"))?
                                .max(0.0) as usize
                        }
                        _ => {}
                    }
                }
                let frozen = state
                    .as_deref()
                    .is_some_and(|value| matches!(value, "frozen" | "frozenSplit"));
                return Ok(
                    (frozen && (frozen_rows > 0 || frozen_columns > 0)).then_some(
                        SpreadsheetFreezePanes {
                            frozen_rows,
                            frozen_columns,
                        },
                    ),
                );
            }
            Event::Eof => return Ok(None),
            _ => {}
        }
    }
}

fn parse_workbook_named_ranges(
    xml: &str,
    sheet_names: &[String],
) -> Result<Vec<SpreadsheetNamedRangeInput>, String> {
    let mut reader = Reader::from_str(xml);
    let mut current: Option<(String, Option<usize>, bool, String)> = None;
    let mut named_ranges = Vec::new();
    loop {
        match reader.read_event().map_err(|error| error.to_string())? {
            Event::Start(element) if element.local_name().as_ref() == b"definedName" => {
                let mut name = None;
                let mut local_sheet_id = None;
                let mut hidden = false;
                for attribute in element.attributes() {
                    let attribute = attribute.map_err(|error| error.to_string())?;
                    match attribute.key.as_ref() {
                        b"name" => name = Some(attribute_value(&attribute)?),
                        b"localSheetId" => {
                            local_sheet_id =
                                Some(attribute_value(&attribute)?.parse::<usize>().map_err(
                                    |error| format!("Invalid named-range sheet scope: {error}"),
                                )?)
                        }
                        b"hidden" => {
                            hidden = matches!(attribute_value(&attribute)?.as_str(), "1" | "true")
                        }
                        _ => {}
                    }
                }
                if let Some(name) = name {
                    current = Some((name, local_sheet_id, hidden, String::new()));
                }
            }
            event @ (Event::Text(_) | Event::GeneralRef(_)) if current.is_some() => {
                if let Some((_, _, _, reference)) = current.as_mut() {
                    reference.push_str(
                        &crate::ooxml::event_text(&event).map_err(|error| error.to_string())?,
                    );
                }
            }
            Event::End(element) if element.local_name().as_ref() == b"definedName" => {
                if let Some((name, local_sheet_id, hidden, range_ref)) = current.take() {
                    let range_ref = range_ref.trim().to_string();
                    if !range_ref.is_empty() {
                        named_ranges.push(SpreadsheetNamedRangeInput {
                            target_sheet_name: sheet_name_from_reference(&range_ref),
                            scope_sheet_name: local_sheet_id
                                .and_then(|index| sheet_names.get(index).cloned()),
                            name,
                            range_ref,
                            hidden,
                        });
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(named_ranges)
}

fn sheet_name_from_reference(reference: &str) -> Option<String> {
    let qualifier = reference.split_once('!')?.0.trim();
    if qualifier.starts_with('[') {
        return None;
    }
    Some(
        qualifier
            .trim_matches('\'')
            .replace("''", "'")
            .trim()
            .to_string(),
    )
    .filter(|name| !name.is_empty())
}

fn parse_cell_xf_number_formats(xml: &str) -> Result<Vec<Option<String>>, String> {
    let mut reader = Reader::from_str(xml);
    let mut in_numfmts = false;
    let mut in_cell_xfs = false;
    let mut custom_formats = HashMap::<u32, String>::new();
    let mut xf_format_ids = Vec::<u32>::new();

    loop {
        match reader.read_event().map_err(|error| error.to_string())? {
            Event::Start(element) if element.local_name().as_ref() == b"numFmts" => {
                in_numfmts = true;
            }
            Event::End(element) if element.local_name().as_ref() == b"numFmts" => {
                in_numfmts = false;
            }
            Event::Start(element) if element.local_name().as_ref() == b"cellXfs" => {
                in_cell_xfs = true;
            }
            Event::End(element) if element.local_name().as_ref() == b"cellXfs" => {
                in_cell_xfs = false;
            }
            Event::Start(element) | Event::Empty(element)
                if in_numfmts && element.local_name().as_ref() == b"numFmt" =>
            {
                let mut id = None;
                let mut code = None;
                for attribute in element.attributes() {
                    let attribute = attribute.map_err(|error| error.to_string())?;
                    match attribute.key.as_ref() {
                        b"numFmtId" => id = attribute_value(&attribute)?.parse::<u32>().ok(),
                        b"formatCode" => code = Some(attribute_value(&attribute)?),
                        _ => {}
                    }
                }
                if let (Some(id), Some(code)) = (id, code) {
                    custom_formats.insert(id, code);
                }
            }
            Event::Start(element) | Event::Empty(element)
                if in_cell_xfs && element.local_name().as_ref() == b"xf" =>
            {
                let mut format_id = 0;
                for attribute in element.attributes() {
                    let attribute = attribute.map_err(|error| error.to_string())?;
                    if attribute.key.as_ref() == b"numFmtId" {
                        format_id = attribute_value(&attribute)?
                            .parse::<u32>()
                            .map_err(|error| format!("Invalid cellXfs numFmtId: {error}"))?;
                    }
                }
                xf_format_ids.push(format_id);
            }
            Event::Eof => break,
            _ => {}
        }
    }

    if xf_format_ids.is_empty() {
        return Err("styles.xml has no cellXfs entries".to_string());
    }
    Ok(xf_format_ids
        .into_iter()
        .map(|id| {
            custom_formats
                .get(&id)
                .cloned()
                .or_else(|| builtin_number_format_code(id).map(str::to_string))
                .filter(|code| !code.eq_ignore_ascii_case("general"))
        })
        .collect())
}

fn parse_worksheet_number_formats(
    xml: &str,
    style_formats: &[Option<String>],
) -> Result<BTreeMap<String, String>, String> {
    let mut reader = Reader::from_str(xml);
    let mut formats = BTreeMap::new();
    let mut position = WorksheetPosition::default();
    loop {
        match reader.read_event().map_err(|error| error.to_string())? {
            Event::Start(element) if element.local_name().as_ref() == b"row" => {
                position.start_row(&element)?;
            }
            Event::Empty(element) if element.local_name().as_ref() == b"row" => {
                position.start_row(&element)?;
                position.end_row();
            }
            Event::Start(element) | Event::Empty(element)
                if element.local_name().as_ref() == b"c" =>
            {
                let (normalized, style_index) = position.cell_attributes(&element)?;
                let style_index = style_index.unwrap_or(0);
                let number_format = style_formats.get(style_index).ok_or_else(|| {
                    format!(
                        "Cell {normalized} references missing cellXfs style index {style_index}"
                    )
                })?;
                if let Some(number_format) = number_format {
                    formats.insert(normalized, number_format.clone());
                }
            }
            Event::End(element) if element.local_name().as_ref() == b"row" => {
                position.end_row();
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(formats)
}

#[derive(Debug, Clone)]
struct OoxmlTheme {
    /// Excel's theme-index order: lt1, dk1, lt2, dk2, accent1..6,
    /// hyperlink, followed-hyperlink.
    colors: [String; 12],
}

impl Default for OoxmlTheme {
    fn default() -> Self {
        Self {
            colors: [
                "#FFFFFF", "#000000", "#E7E6E6", "#44546A", "#4472C4", "#ED7D31", "#A5A5A5",
                "#FFC000", "#5B9BD5", "#70AD47", "#0563C1", "#954F72",
            ]
            .map(str::to_string),
        }
    }
}

fn read_ooxml_theme(archive: &mut zip::ZipArchive<std::fs::File>) -> Result<OoxmlTheme, String> {
    let Some(xml) = crate::ooxml::zip_text_optional(archive, "xl/theme/theme1.xml")? else {
        return Ok(OoxmlTheme::default());
    };
    parse_ooxml_theme(&xml)
}

fn parse_ooxml_theme(xml: &str) -> Result<OoxmlTheme, String> {
    let root = parse_xml_tree(xml)?;
    let Some(scheme) = root.descendant("clrScheme") else {
        return Ok(OoxmlTheme::default());
    };
    let mut theme = OoxmlTheme::default();
    for (index, name) in [
        "lt1", "dk1", "lt2", "dk2", "accent1", "accent2", "accent3", "accent4", "accent5",
        "accent6", "hlink", "folHlink",
    ]
    .iter()
    .enumerate()
    {
        let Some(slot) = scheme.child(name) else {
            continue;
        };
        let value = slot
            .descendant("srgbClr")
            .and_then(|node| node.attributes.get("val"))
            .or_else(|| {
                slot.descendant("sysClr")
                    .and_then(|node| node.attributes.get("lastClr"))
            });
        if let Some(color) = value.and_then(|value| normalized_hex_color(value)) {
            theme.colors[index] = color;
        }
    }
    Ok(theme)
}

/// What the import records for a cell that carries one cellXf: its modeled
/// style and its number format. The export compares a cell against this to
/// tell an edit from what the file already said.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct ImportedCellXf {
    pub(super) style: SpreadsheetCellStyle,
    pub(super) number_format: Option<String>,
}

/// One entry per cellXf, read exactly as the import reads them.
pub(super) fn imported_cell_xfs(
    styles_xml: &str,
    theme_xml: Option<&str>,
) -> Result<Vec<ImportedCellXf>, String> {
    let theme = match theme_xml {
        Some(xml) => parse_ooxml_theme(xml)?,
        None => OoxmlTheme::default(),
    };
    let styles = parse_cell_xf_styles(styles_xml, &theme)?;
    let number_formats = parse_cell_xf_number_formats(styles_xml)?;
    if styles.len() != number_formats.len() {
        return Err(format!(
            "styles.xml gives {} cell formats and {} number formats",
            styles.len(),
            number_formats.len()
        ));
    }
    Ok(styles
        .into_iter()
        .zip(number_formats)
        .map(|(style, number_format)| ImportedCellXf {
            style,
            number_format,
        })
        .collect())
}

fn parse_cell_xf_styles(
    xml: &str,
    theme: &OoxmlTheme,
) -> Result<Vec<SpreadsheetCellStyle>, String> {
    let mut reader = Reader::from_str(xml);
    let (mut in_fonts, mut in_fills, mut in_borders, mut in_cell_xfs) =
        (false, false, false, false);
    let (mut fonts, mut fills, mut borders, mut xfs) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut font: Option<ParsedFont> = None;
    let mut fill: Option<ParsedFill> = None;
    let mut border: Option<SpreadsheetBorders> = None;
    let mut border_edge: Option<(String, String, String)> = None;
    let mut xf: Option<ParsedXf> = None;

    loop {
        match reader.read_event().map_err(|error| error.to_string())? {
            Event::Start(element) => {
                let name = element.local_name();
                match name.as_ref() {
                    b"fonts" => in_fonts = true,
                    b"fills" => in_fills = true,
                    b"borders" => in_borders = true,
                    b"cellXfs" => in_cell_xfs = true,
                    b"font" if in_fonts => font = Some(ParsedFont::default()),
                    b"b" if font.is_some() => font.as_mut().unwrap().bold = true,
                    b"i" if font.is_some() => font.as_mut().unwrap().italic = true,
                    b"u" if font.is_some() => font.as_mut().unwrap().underline = true,
                    b"color" if font.is_some() => {
                        font.as_mut().unwrap().color = parse_ooxml_color(&element, theme)?;
                    }
                    b"fill" if in_fills => fill = Some(ParsedFill::default()),
                    b"patternFill" if fill.is_some() => {
                        fill.as_mut().unwrap().solid = attribute_named(&element, b"patternType")?
                            .is_some_and(|value| value == "solid");
                    }
                    b"fgColor" if fill.is_some() => {
                        fill.as_mut().unwrap().color = parse_ooxml_color(&element, theme)?;
                    }
                    b"border" if in_borders => border = Some(SpreadsheetBorders::default()),
                    b"top" | b"right" | b"bottom" | b"left" if border.is_some() => {
                        if let Some(style) = attribute_named(&element, b"style")? {
                            border_edge = Some((
                                String::from_utf8_lossy(name.as_ref()).into_owned(),
                                normalize_border_style(&style).to_string(),
                                "#000000".to_string(),
                            ));
                        }
                    }
                    b"color" if border_edge.is_some() => {
                        if let Some(color) = parse_ooxml_color(&element, theme)? {
                            border_edge.as_mut().unwrap().2 = color;
                        }
                    }
                    b"xf" if in_cell_xfs => xf = Some(parse_xf(&element)?),
                    b"alignment" if xf.is_some() => {
                        apply_alignment(xf.as_mut().unwrap(), &element)?
                    }
                    _ => {}
                }
            }
            Event::Empty(element) => {
                let name = element.local_name();
                match name.as_ref() {
                    b"font" if in_fonts => fonts.push(ParsedFont::default()),
                    b"b" if font.is_some() => font.as_mut().unwrap().bold = true,
                    b"i" if font.is_some() => font.as_mut().unwrap().italic = true,
                    b"u" if font.is_some() => font.as_mut().unwrap().underline = true,
                    b"color" if font.is_some() => {
                        font.as_mut().unwrap().color = parse_ooxml_color(&element, theme)?;
                    }
                    b"fill" if in_fills => fills.push(ParsedFill::default()),
                    b"patternFill" if fill.is_some() => {
                        fill.as_mut().unwrap().solid = attribute_named(&element, b"patternType")?
                            .is_some_and(|value| value == "solid");
                    }
                    b"fgColor" if fill.is_some() => {
                        fill.as_mut().unwrap().color = parse_ooxml_color(&element, theme)?;
                    }
                    b"border" if in_borders => borders.push(SpreadsheetBorders::default()),
                    b"top" | b"right" | b"bottom" | b"left" if border.is_some() => {
                        if let Some(style) = attribute_named(&element, b"style")? {
                            set_border_edge(
                                border.as_mut().unwrap(),
                                name.as_ref(),
                                SpreadsheetBorderEdge {
                                    style: normalize_border_style(&style).to_string(),
                                    color: "#000000".to_string(),
                                },
                            );
                        }
                    }
                    b"color" if border_edge.is_some() => {
                        if let Some(color) = parse_ooxml_color(&element, theme)? {
                            border_edge.as_mut().unwrap().2 = color;
                        }
                    }
                    b"xf" if in_cell_xfs => xfs.push(parse_xf(&element)?),
                    b"alignment" if xf.is_some() => {
                        apply_alignment(xf.as_mut().unwrap(), &element)?
                    }
                    _ => {}
                }
            }
            Event::End(element) => match element.local_name().as_ref() {
                b"fonts" => in_fonts = false,
                b"fills" => in_fills = false,
                b"borders" => in_borders = false,
                b"cellXfs" => in_cell_xfs = false,
                b"font" if font.is_some() => fonts.push(font.take().unwrap()),
                b"fill" if fill.is_some() => fills.push(fill.take().unwrap()),
                b"top" | b"right" | b"bottom" | b"left" if border_edge.is_some() => {
                    let (edge, style, color) = border_edge.take().unwrap();
                    set_border_edge(
                        border.as_mut().unwrap(),
                        edge.as_bytes(),
                        SpreadsheetBorderEdge { style, color },
                    );
                }
                b"border" if border.is_some() => borders.push(border.take().unwrap()),
                b"xf" if xf.is_some() => xfs.push(xf.take().unwrap()),
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
    }
    if xfs.is_empty() {
        return Err("styles.xml has no cellXfs entries".to_string());
    }
    Ok(xfs
        .into_iter()
        .map(|xf| {
            let mut style = SpreadsheetCellStyle::default();
            // Id zero is the workbook default. Workbench's paper defaults
            // already render it; projecting only overrides avoids hundreds
            // of thousands of redundant style rows in a large workbook.
            if xf.font_id > 0 {
                if let Some(font) = fonts.get(xf.font_id) {
                    style.bold = font.bold.then_some(true);
                    style.italic = font.italic.then_some(true);
                    style.underline = font.underline.then_some(true);
                    style.font_color = font.color.clone();
                }
            }
            if xf.fill_id > 1 {
                if let Some(fill) = fills.get(xf.fill_id).filter(|fill| fill.solid) {
                    style.fill_color = fill.color.clone();
                }
            }
            if xf.border_id > 0 {
                style.borders = borders
                    .get(xf.border_id)
                    .cloned()
                    .filter(|border| !border.is_empty());
            }
            style.align_h = xf.align_h;
            style.align_v = xf.align_v;
            style
        })
        .collect())
}

#[cfg(test)]
fn parse_worksheet_cell_styles(
    xml: &str,
    styles: &[SpreadsheetCellStyle],
) -> Result<BTreeMap<String, SpreadsheetCellStyle>, String> {
    let mut reader = Reader::from_str(xml);
    let mut result = BTreeMap::new();
    let mut position = WorksheetPosition::default();
    loop {
        match reader.read_event().map_err(|error| error.to_string())? {
            Event::Start(element) if element.local_name().as_ref() == b"row" => {
                position.start_row(&element)?;
            }
            Event::Empty(element) if element.local_name().as_ref() == b"row" => {
                position.start_row(&element)?;
                position.end_row();
            }
            Event::Start(element) | Event::Empty(element)
                if element.local_name().as_ref() == b"c" =>
            {
                let (normalized, style_index) = position.cell_attributes(&element)?;
                let Some(style_index) = style_index else {
                    continue;
                };
                let style = styles.get(style_index).ok_or_else(|| {
                    format!(
                        "Cell {normalized} references missing cellXfs style index {style_index}"
                    )
                })?;
                if !style.is_unstyled() {
                    result.insert(normalized, style.clone());
                }
            }
            Event::End(element) if element.local_name().as_ref() == b"row" => {
                position.end_row();
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(result)
}

fn parse_xf(element: &quick_xml::events::BytesStart<'_>) -> Result<ParsedXf, String> {
    let parse_id = |name: &[u8]| -> Result<usize, String> {
        attribute_named(element, name)?
            .as_deref()
            .unwrap_or("0")
            .parse::<usize>()
            .map_err(|error| format!("Invalid cellXfs id: {error}"))
    };
    Ok(ParsedXf {
        font_id: parse_id(b"fontId")?,
        fill_id: parse_id(b"fillId")?,
        border_id: parse_id(b"borderId")?,
        ..Default::default()
    })
}

fn apply_alignment(
    xf: &mut ParsedXf,
    element: &quick_xml::events::BytesStart<'_>,
) -> Result<(), String> {
    xf.align_h = attribute_named(element, b"horizontal")?
        .filter(|value| matches!(value.as_str(), "left" | "center" | "right"));
    xf.align_v = attribute_named(element, b"vertical")?.and_then(|value| match value.as_str() {
        "top" | "bottom" => Some(value),
        "center" => Some("middle".to_string()),
        _ => None,
    });
    Ok(())
}

fn attribute_named(
    element: &quick_xml::events::BytesStart<'_>,
    name: &[u8],
) -> Result<Option<String>, String> {
    for attribute in element.attributes() {
        let attribute = attribute.map_err(|error| error.to_string())?;
        if attribute.key.as_ref() == name {
            return Ok(Some(attribute_value(&attribute)?));
        }
    }
    Ok(None)
}

fn parse_ooxml_color(
    element: &quick_xml::events::BytesStart<'_>,
    theme: &OoxmlTheme,
) -> Result<Option<String>, String> {
    if let Some(rgb) = attribute_named(element, b"rgb")? {
        if let Some(color) = normalized_hex_color(&rgb) {
            return Ok(Some(apply_ooxml_tint(&color, color_tint(element)?)));
        }
    }
    if let Some(theme_index) =
        attribute_named(element, b"theme")?.and_then(|value| value.parse::<usize>().ok())
    {
        let tint = color_tint(element)?;
        return Ok(theme
            .colors
            .get(theme_index)
            .map(|value| apply_ooxml_tint(value, tint)));
    }
    if let Some(indexed) =
        attribute_named(element, b"indexed")?.and_then(|value| value.parse::<usize>().ok())
    {
        // ECMA-376 legacy indexed palette. Modern workbooks normally use
        // rgb/theme colors, but old templates still rely on these entries.
        const INDEXED: [&str; 64] = [
            "#000000", "#FFFFFF", "#FF0000", "#00FF00", "#0000FF", "#FFFF00", "#FF00FF", "#00FFFF",
            "#000000", "#FFFFFF", "#FF0000", "#00FF00", "#0000FF", "#FFFF00", "#FF00FF", "#00FFFF",
            "#800000", "#008000", "#000080", "#808000", "#800080", "#008080", "#C0C0C0", "#808080",
            "#9999FF", "#993366", "#FFFFCC", "#CCFFFF", "#660066", "#FF8080", "#0066CC", "#CCCCFF",
            "#000080", "#FF00FF", "#FFFF00", "#00FFFF", "#800080", "#800000", "#008080", "#0000FF",
            "#00CCFF", "#CCFFFF", "#CCFFCC", "#FFFF99", "#99CCFF", "#FF99CC", "#CC99FF", "#FFCC99",
            "#3366FF", "#33CCCC", "#99CC00", "#FFCC00", "#FF9900", "#FF6600", "#666699", "#969696",
            "#003366", "#339966", "#003300", "#333300", "#993300", "#993366", "#333399", "#333333",
        ];
        return Ok(INDEXED.get(indexed).map(|value| (*value).to_string()));
    }
    Ok(None)
}

fn color_tint(element: &quick_xml::events::BytesStart<'_>) -> Result<f64, String> {
    Ok(attribute_named(element, b"tint")?
        .and_then(|value| value.parse::<f64>().ok())
        .unwrap_or(0.0)
        .clamp(-1.0, 1.0))
}

fn normalized_hex_color(value: &str) -> Option<String> {
    let value = value.trim().trim_start_matches('#');
    let value = value.get(value.len().saturating_sub(6)..).unwrap_or(value);
    (value.len() == 6 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| format!("#{}", value.to_ascii_uppercase()))
}

/// Excel applies tint to the HSL luminance channel: positive values blend
/// toward white, negative values toward black. Keeping this at the OOXML
/// boundary means every consumer sees the final literal color.
fn apply_ooxml_tint(color: &str, tint: f64) -> String {
    if tint.abs() < f64::EPSILON {
        return color.to_string();
    }
    let Some(raw) = color.strip_prefix('#') else {
        return color.to_string();
    };
    let Ok(rgb) = u32::from_str_radix(raw, 16) else {
        return color.to_string();
    };
    let r = ((rgb >> 16) & 0xff) as f64 / 255.0;
    let g = ((rgb >> 8) & 0xff) as f64 / 255.0;
    let b = (rgb & 0xff) as f64 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let mut h = 0.0;
    let mut s = 0.0;
    let mut l = (max + min) / 2.0;
    if (max - min).abs() > f64::EPSILON {
        let delta = max - min;
        s = if l > 0.5 {
            delta / (2.0 - max - min)
        } else {
            delta / (max + min)
        };
        h = if (max - r).abs() < f64::EPSILON {
            (g - b) / delta + if g < b { 6.0 } else { 0.0 }
        } else if (max - g).abs() < f64::EPSILON {
            (b - r) / delta + 2.0
        } else {
            (r - g) / delta + 4.0
        } / 6.0;
    }
    l = if tint < 0.0 {
        l * (1.0 + tint)
    } else {
        l * (1.0 - tint) + tint
    };
    let hue = |p: f64, q: f64, mut t: f64| {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    let (r, g, b) = if s.abs() < f64::EPSILON {
        (l, l, l)
    } else {
        let q = if l < 0.5 {
            l * (1.0 + s)
        } else {
            l + s - l * s
        };
        let p = 2.0 * l - q;
        (
            hue(p, q, h + 1.0 / 3.0),
            hue(p, q, h),
            hue(p, q, h - 1.0 / 3.0),
        )
    };
    format!(
        "#{:02X}{:02X}{:02X}",
        (r * 255.0).floor() as u8,
        (g * 255.0).floor() as u8,
        (b * 255.0).floor() as u8
    )
}

fn normalize_border_style(style: &str) -> &str {
    match style {
        "medium" | "thick" | "double" => style,
        _ => "thin",
    }
}

fn set_border_edge(borders: &mut SpreadsheetBorders, name: &[u8], edge: SpreadsheetBorderEdge) {
    match name {
        b"top" => borders.top = Some(edge),
        b"right" => borders.right = Some(edge),
        b"bottom" => borders.bottom = Some(edge),
        b"left" => borders.left = Some(edge),
        _ => {}
    }
}

/// ECMA-376 built-ins that have stable, widely implemented format codes.
/// IDs 5-8 and 37-44 are locale-sensitive; the en-US codes match Excel's
/// default OOXML interpretation and preserve the financial formats most
/// commonly found in imported models. Custom workbook codes always win.
fn builtin_number_format_code(id: u32) -> Option<&'static str> {
    Some(match id {
        0 => "General",
        1 => "0",
        2 => "0.00",
        3 => "#,##0",
        4 => "#,##0.00",
        5 => "$#,##0;($#,##0)",
        6 => "$#,##0;[Red]($#,##0)",
        7 => "$#,##0.00;($#,##0.00)",
        8 => "$#,##0.00;[Red]($#,##0.00)",
        9 => "0%",
        10 => "0.00%",
        11 => "0.00E+00",
        12 => "# ?/?",
        13 => "# ??/??",
        14 => "mm-dd-yy",
        15 => "d-mmm-yy",
        16 => "d-mmm",
        17 => "mmm-yy",
        18 => "h:mm AM/PM",
        19 => "h:mm:ss AM/PM",
        20 => "h:mm",
        21 => "h:mm:ss",
        22 => "m/d/yy h:mm",
        37 => "#,##0;(#,##0)",
        38 => "#,##0;[Red](#,##0)",
        39 => "#,##0.00;(#,##0.00)",
        40 => "#,##0.00;[Red](#,##0.00)",
        41 => "_(* #,##0_);_(* (#,##0);_(* \"-\"_);_(@_)",
        42 => "_($* #,##0_);_($* (#,##0);_($* \"-\"_);_(@_)",
        43 => "_(* #,##0.00_);_(* (#,##0.00);_(* \"-\"??_);_(@_)",
        44 => "_($* #,##0.00_);_($* (#,##0.00);_($* \"-\"??_);_(@_)",
        45 => "mm:ss",
        46 => "[h]:mm:ss",
        47 => "mmss.0",
        48 => "##0.0E+0",
        49 => "@",
        _ => return None,
    })
}

fn read_xlsx_formula_maps_by_kind(
    path: &Path,
    select: impl Fn(WorksheetFormulaMaps) -> BTreeMap<String, String>,
) -> Result<SheetFormulaMaps, String> {
    let mut archive =
        super::package_budget::open_package(path, &SpreadsheetOperationContext::default())?;
    let workbook_xml = crate::ooxml::zip_text(&mut archive, "xl/workbook.xml")?;
    let relationships_xml = crate::ooxml::zip_text(&mut archive, "xl/_rels/workbook.xml.rels")?;
    let relationship_targets = parse_relationship_targets(&relationships_xml)?;
    let sheets = parse_workbook_sheets(&workbook_xml)?;
    let mut result = BTreeMap::new();

    for (sheet_name, relationship_id, _) in sheets {
        let target = relationship_targets.get(&relationship_id).ok_or_else(|| {
            format!("Worksheet '{sheet_name}' references missing relationship '{relationship_id}'")
        })?;
        let part_name = resolve_workbook_target(target)?;
        let worksheet_xml = crate::ooxml::zip_text(&mut archive, &part_name)?;
        let formulas = parse_worksheet_formulas(&worksheet_xml).map_err(|error| {
            format!("Could not read formulas from worksheet '{sheet_name}': {error}")
        })?;
        result.insert(sheet_name, select(formulas));
    }
    Ok(result)
}

fn attribute_value(attribute: &Attribute<'_>) -> Result<String, String> {
    let raw = String::from_utf8_lossy(&attribute.value);
    quick_xml::escape::unescape(&raw)
        .map(|value| value.into_owned())
        .map_err(|error| error.to_string())
}

fn parse_relationship_targets(xml: &str) -> Result<HashMap<String, String>, String> {
    let mut reader = Reader::from_str(xml);
    let mut targets = HashMap::new();
    let mut seen_ids = HashSet::new();
    loop {
        match reader.read_event().map_err(|error| error.to_string())? {
            Event::Start(element) | Event::Empty(element)
                if element.local_name().as_ref() == b"Relationship" =>
            {
                let mut id = None;
                let mut target = None;
                let mut external = false;
                for attribute in element.attributes() {
                    let attribute = attribute.map_err(|error| error.to_string())?;
                    match attribute.key.as_ref() {
                        b"Id" => id = Some(attribute_value(&attribute)?),
                        b"Target" => target = Some(attribute_value(&attribute)?),
                        b"TargetMode" => {
                            external = attribute_value(&attribute)?.eq_ignore_ascii_case("external")
                        }
                        _ => {}
                    }
                }
                if let Some(id) = id.as_ref() {
                    if !seen_ids.insert(id.clone()) {
                        return Err("Workbook package contains duplicate relationship IDs; import cannot choose a worksheet unambiguously.".into());
                    }
                }
                if !external {
                    if let (Some(id), Some(target)) = (id, target) {
                        targets.insert(id, target);
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(targets)
}

/// Workbook sheet entries: `(name, relationship id, visibility)`. The
/// `state` attribute is the only visibility source — a missing or unknown
/// value is `Visible` (see `SheetVisibility::from_workbook_state`).
fn parse_workbook_sheets(xml: &str) -> Result<Vec<(String, String, SheetVisibility)>, String> {
    let mut reader = quick_xml::NsReader::from_str(xml);
    let mut sheets = Vec::new();
    loop {
        match reader.read_event().map_err(|error| error.to_string())? {
            Event::Start(element) | Event::Empty(element)
                if element.local_name().as_ref() == b"sheet" =>
            {
                let mut name = None;
                let mut relationship_id = None;
                let mut state = None;
                for attribute in element.attributes() {
                    let attribute = attribute.map_err(|error| error.to_string())?;
                    match attribute.key.as_ref() {
                        b"name" => name = Some(attribute_value(&attribute)?),
                        _ if matches!(
                            reader.resolver().resolve_attribute(attribute.key),
                            (quick_xml::name::ResolveResult::Bound(namespace), local)
                                if local.as_ref() == b"id" && matches!(namespace.as_ref(),
                                    b"http://schemas.openxmlformats.org/officeDocument/2006/relationships"
                                    | b"http://purl.oclc.org/ooxml/officeDocument/relationships")
                        ) =>
                        {
                            if relationship_id
                                .replace(attribute_value(&attribute)?)
                                .is_some()
                            {
                                return Err("Workbook sheet has multiple relationship IDs; import cannot choose its content safely.".into());
                            }
                        }
                        b"state" => state = Some(attribute_value(&attribute)?),
                        _ => {}
                    }
                }
                let name = name.filter(|value| !value.is_empty()).ok_or_else(|| {
                    "Workbook sheet is missing its name; repair the workbook in its original application and try again.".to_string()
                })?;
                let relationship_id = relationship_id
                    .filter(|value| !value.trim().is_empty())
                    .ok_or_else(|| {
                        "Workbook sheet is missing its relationship ID; repair the workbook in its original application and try again.".to_string()
                    })?;
                sheets.push((
                    name,
                    relationship_id,
                    SheetVisibility::from_workbook_state(state.as_deref()),
                ));
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(sheets)
}

/// Whether a worksheet element is a what-if data-table formula
/// (`<f t="dataTable" …/>`). The one predicate import disclosure, export
/// preservation and the rebuild guard share.
pub(super) fn is_data_table_formula(
    element: &quick_xml::events::BytesStart<'_>,
) -> Result<bool, String> {
    Ok(element.local_name().as_ref() == b"f"
        && attribute_named(element, b"t")?.as_deref() == Some("dataTable"))
}

/// Whether a worksheet element is an array formula (`<f t="array" …>`).
pub(super) fn is_array_formula(
    element: &quick_xml::events::BytesStart<'_>,
) -> Result<bool, String> {
    Ok(element.local_name().as_ref() == b"f"
        && attribute_named(element, b"t")?.as_deref() == Some("array"))
}

/// The range the array formula `element`, in `cell`, declares it fills.
/// A declaration that is not a range in the grid starting at `cell` is an
/// error: it is the file's claim about which cells hold the formula's
/// results, and a wrong one cannot be imported as if it were right.
fn declared_array_range(
    element: &quick_xml::events::BytesStart<'_>,
    cell: Option<&str>,
) -> Result<ArrayRange, String> {
    let anchor = cell
        .and_then(parse_cell_ref)
        .ok_or("Worksheet array formula has no cell reference")?;
    ArrayRange::declared(anchor, attribute_named(element, b"ref")?.as_deref())
        .map_err(|error| error.to_string())
}

/// A sheet's declared array ranges as the model keeps them: proven to
/// share no cell, and only those reaching past their formula's own cell,
/// the ones that own stored values.
fn multi_cell_array_ranges(declared: Vec<ArrayRange>) -> Result<Vec<String>, String> {
    let ranges = DisjointArrayRanges::new(declared).map_err(|error| error.to_string())?;
    Ok(ranges
        .iter()
        .filter(|range| !range.is_single_cell())
        .map(|range| range.to_a1())
        .collect())
}

/// Resolve a workbook relationship target ("worksheets/sheet1.xml",
/// "./worksheets/sheet1.xml", "/xl/worksheets/sheet1.xml") to its package
/// part name. The one resolver for import, surgery and package integrity.
pub(crate) fn resolve_workbook_target(target: &str) -> Result<String, String> {
    let trimmed = target.trim_start_matches("./").trim_start_matches('/');
    let rooted = if trimmed.starts_with("xl/") {
        trimmed.to_string()
    } else {
        format!("xl/{trimmed}")
    };
    let mut parts = Vec::new();
    for part in rooted.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop().ok_or_else(|| {
                    format!("Worksheet target escapes the package root: {target}")
                })?;
            }
            _ => parts.push(part),
        }
    }
    Ok(parts.join("/"))
}

/// Extract one `<col min=".." max=".." width=".."/>` spec into per-column
/// engine pixels (`px = width * 7 + 5`, the inverse of the export-side
/// `excel_width_from_px`). Ranges wider than the cap are skipped: an
/// explicit width on a 16,384-column blanket spec is a sheet default, not
/// per-column intent, and would bloat the projection with dead rows.
/// The bounded pixel projection used for imported OOXML column widths.
/// Export compares against this same projection before replacing an original
/// width: a lossy inverse must not rewrite a dimension the user never changed.
/// Callers validate that the source width is positive and finite.
pub(super) fn column_width_pixels(width: f64) -> u32 {
    (width * 7.0 + 5.0).round().clamp(1.0, 4_096.0) as u32
}

fn collect_column_widths(
    element: &quick_xml::events::BytesStart<'_>,
    out: &mut Vec<(u32, u32)>,
) -> Result<(), String> {
    const RANGE_CAP: u32 = 256;
    let mut min = None;
    let mut max = None;
    let mut width = None;
    for attribute in element.attributes() {
        let attribute = attribute.map_err(|error| error.to_string())?;
        match attribute.key.as_ref() {
            b"min" => min = attribute_value(&attribute)?.parse::<u32>().ok(),
            b"max" => max = attribute_value(&attribute)?.parse::<u32>().ok(),
            b"width" => width = attribute_value(&attribute)?.parse::<f64>().ok(),
            _ => {}
        }
    }
    let (Some(min), Some(max), Some(width)) = (min, max, width) else {
        return Ok(());
    };
    if min == 0 || max < min || max - min >= RANGE_CAP || !width.is_finite() || width <= 0.0 {
        return Ok(());
    }
    let px = column_width_pixels(width);
    for col in min..=max {
        out.push((col, px));
    }
    Ok(())
}

fn formula_attributes(
    element: &quick_xml::events::BytesStart<'_>,
) -> Result<(Option<String>, Option<String>), String> {
    let mut formula_type = None;
    let mut shared_index = None;
    for attribute in element.attributes() {
        let attribute = attribute.map_err(|error| error.to_string())?;
        match attribute.key.as_ref() {
            b"t" => formula_type = Some(attribute_value(&attribute)?),
            b"si" => shared_index = Some(attribute_value(&attribute)?),
            _ => {}
        }
    }
    Ok((formula_type, shared_index))
}

fn parse_worksheet_formulas(xml: &str) -> Result<WorksheetFormulaMaps, String> {
    let mut reader = Reader::from_str(xml);
    let mut current_cell = None;
    let mut current_formula: Option<RawFormula> = None;
    let mut raw_formulas = Vec::new();

    loop {
        match reader.read_event().map_err(|error| error.to_string())? {
            Event::Start(element) if element.local_name().as_ref() == b"c" => {
                current_cell = None;
                for attribute in element.attributes() {
                    let attribute = attribute.map_err(|error| error.to_string())?;
                    if attribute.key.as_ref() == b"r" {
                        current_cell = Some(attribute_value(&attribute)?);
                    }
                }
            }
            Event::End(element) if element.local_name().as_ref() == b"c" => {
                current_cell = None;
            }
            Event::Start(element) if element.local_name().as_ref() == b"f" => {
                let cell = current_cell
                    .clone()
                    .ok_or("Worksheet formula has no cell reference")?;
                let (formula_type, shared_index) = formula_attributes(&element)?;
                current_formula = Some(RawFormula {
                    cell,
                    formula_type,
                    shared_index,
                    text: String::new(),
                });
            }
            Event::Empty(element) if element.local_name().as_ref() == b"f" => {
                let cell = current_cell
                    .clone()
                    .ok_or("Worksheet formula has no cell reference")?;
                let (formula_type, shared_index) = formula_attributes(&element)?;
                raw_formulas.push(RawFormula {
                    cell,
                    formula_type,
                    shared_index,
                    text: String::new(),
                });
            }
            event @ (Event::Text(_) | Event::GeneralRef(_)) if current_formula.is_some() => {
                current_formula
                    .as_mut()
                    .expect("checked above")
                    .text
                    .push_str(
                        &crate::ooxml::event_text(&event).map_err(|error| error.to_string())?,
                    );
            }
            Event::CData(text) if current_formula.is_some() => {
                current_formula
                    .as_mut()
                    .expect("checked above")
                    .text
                    .push_str(&String::from_utf8_lossy(text.as_ref()));
            }
            Event::End(element) if element.local_name().as_ref() == b"f" => {
                if let Some(formula) = current_formula.take() {
                    raw_formulas.push(formula);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }

    resolve_raw_formulas(raw_formulas)
}

fn resolve_raw_formulas(raw_formulas: Vec<RawFormula>) -> Result<WorksheetFormulaMaps, String> {
    let mut masters = HashMap::new();
    for formula in &raw_formulas {
        if formula.formula_type.as_deref() != Some("shared") || formula.text.is_empty() {
            continue;
        }
        let shared_index = formula
            .shared_index
            .clone()
            .ok_or_else(|| format!("Shared formula master {} has no shared index", formula.cell))?;
        masters.insert(
            shared_index,
            SharedFormulaMaster {
                cell: formula.cell.clone(),
                text: formula.text.clone(),
            },
        );
    }

    let mut formulas = WorksheetFormulaMaps::default();
    for formula in raw_formulas {
        if formula.formula_type.as_deref() == Some("shared") && formula.text.is_empty() {
            let shared_index = formula.shared_index.as_deref().ok_or_else(|| {
                format!(
                    "Shared formula follower {} has no shared index",
                    formula.cell
                )
            })?;
            let master = masters.get(shared_index).ok_or_else(|| {
                format!(
                    "Shared formula follower {} references missing master {}",
                    formula.cell, shared_index
                )
            })?;
            let expanded = shift_shared_formula(&master.text, &master.cell, &formula.cell)?;
            formulas
                .shared_followers
                .insert(formula.cell.clone(), expanded.clone());
            formulas.all.insert(formula.cell, expanded);
        } else if !formula.text.is_empty() {
            formulas
                .all
                .insert(formula.cell, with_formula_prefix(&formula.text));
        }
    }
    Ok(formulas)
}

fn with_formula_prefix(formula: &str) -> String {
    if formula.starts_with('=') {
        formula.to_string()
    } else {
        format!("={formula}")
    }
}

fn shift_shared_formula(formula: &str, source: &str, target: &str) -> Result<String, String> {
    let (source_column, source_row) =
        parse_cell_ref(source).ok_or_else(|| format!("Invalid shared formula cell {source}"))?;
    let (target_column, target_row) =
        parse_cell_ref(target).ok_or_else(|| format!("Invalid shared formula cell {target}"))?;
    let row_offset = target_row as i64 - source_row as i64;
    let column_offset = target_column as i64 - source_column as i64;
    Ok(rewrite_formula_references(
        &with_formula_prefix(formula),
        row_offset,
        column_offset,
    ))
}

/// Whether `character` is one of Excel's name characters
/// (`name_characters!`). ASCII is answered directly (letters, digits, `_`,
/// `.`: what the class matches there, as a test locks); anything else asks
/// the class itself.
fn is_name_character(character: char) -> bool {
    if character.is_ascii() {
        return character.is_ascii_alphanumeric() || matches!(character, '_' | '.');
    }
    let mut buffer = [0u8; 4];
    NAME_CHARACTER.is_match(character.encode_utf8(&mut buffer))
}

/// A name character, or `$`, which anchors a reference. A reference never
/// starts or ends inside an identifier, so `Übersicht!A1` is not read as
/// `bersicht!A1`, nor `ข้อมูล!A1` as a bare `A1`.
fn is_identifier_character(character: char) -> bool {
    is_name_character(character) || character == '$'
}

/// What cannot follow a reference: an identifier character, `(` (a
/// function such as `LOG10(`), or `!`, after which the match was a sheet
/// qualifier (`Jan:Mar!#REF!`), not a reference.
fn rejects_reference_after(character: char) -> bool {
    is_identifier_character(character) || matches!(character, '(' | '!')
}

fn column_number(letters: &str) -> i64 {
    letters.bytes().fold(0i64, |column, byte| {
        column * 26 + i64::from(byte.to_ascii_uppercase() - b'A' + 1)
    })
}

/// A column label moved by `offset` unless `$`-anchored; `None` off the sheet.
fn shift_column(anchor: &str, letters: &str, offset: i64) -> Option<String> {
    let column = column_number(letters) + if anchor.is_empty() { offset } else { 0 };
    (1..=16_384)
        .contains(&column)
        .then(|| format!("{anchor}{}", column_label_one_based(column as usize)))
}

/// A row number moved by `offset` unless `$`-anchored; `None` off the sheet.
fn shift_row(anchor: &str, digits: &str, offset: i64) -> Option<String> {
    let row = digits.parse::<i64>().ok()? + if anchor.is_empty() { offset } else { 0 };
    (1..=1_048_576)
        .contains(&row)
        .then(|| format!("{anchor}{row}"))
}

fn shift_endpoint(
    column_anchor: &str,
    letters: &str,
    row_anchor: &str,
    row: &str,
    row_offset: i64,
    column_offset: i64,
) -> Option<String> {
    let column = shift_column(column_anchor, letters, column_offset)?;
    let row = shift_row(row_anchor, row, row_offset)?;
    Some(format!("{column}{row}"))
}

/// What the formula walker found at one position.
pub(super) enum FormulaReferenceKind<'a> {
    /// A cell or cell range (`A1`, `$A$1:B2`, `Sheet1!A1`), as
    /// `A1_REFERENCE` captures it.
    Cells(regex::Captures<'a>),
    /// A whole-row or whole-column range (`A:A`, `$A:$C`, `5:5`, `$5:$7`),
    /// as `WHOLE_AXIS_REFERENCE` captures it.
    WholeAxis(regex::Captures<'a>),
}

/// One reference in a formula, outside string literals and
/// structured-reference brackets.
pub(super) struct FormulaReference<'a> {
    /// Byte span of the whole reference, sheet qualifier included.
    pub(super) span: std::ops::Range<usize>,
    /// The first `Sheet!` qualifier as written (quotes kept), without `!`;
    /// a 3D span keeps both ends (`Jan:Mar`). [`qualifier_sheets`] reads it.
    pub(super) sheet: Option<&'a str>,
    /// The external-workbook prefix (`[1]` in `[1]Rates!$B$2`, or the
    /// `[...]` part of a quoted `'[1]Rates'!` / `'C:\x\[Book.xlsx]Rates'!`)
    /// when the reference points into ANOTHER workbook: its sheet is never
    /// one of this workbook's sheets, whatever it is called.
    pub(super) workbook: Option<&'a str>,
    pub(super) kind: FormulaReferenceKind<'a>,
}

/// The 1-based first and last index a whole-row/column reference covers,
/// in source order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AxisBand {
    Columns(i64, i64),
    Rows(i64, i64),
}

impl FormulaReference<'_> {
    /// The band of a whole-row/column reference; `None` for cells or an
    /// index past the sheet's edge.
    pub(super) fn axis_band(&self) -> Option<AxisBand> {
        let FormulaReferenceKind::WholeAxis(captures) = &self.kind else {
            return None;
        };
        let text = |name: &str| captures.name(name).map(|value| value.as_str());
        if let (Some(first), Some(last)) = (text("col1"), text("col2")) {
            let (first, last) = (column_number(first), column_number(last));
            let inside = [first, last]
                .iter()
                .all(|column| (1..=16_384).contains(column));
            return inside.then_some(AxisBand::Columns(first, last));
        }
        let first = text("row1")?.parse::<i64>().ok()?;
        let last = text("row2")?.parse::<i64>().ok()?;
        let inside = [first, last]
            .iter()
            .all(|row| (1..=1_048_576).contains(row));
        inside.then_some(AxisBand::Rows(first, last))
    }
}

/// The sheet names a qualifier (as [`FormulaReference::sheet`] holds it)
/// names, unquoted with doubled quotes undone: one name, or a 3D span's
/// first and last.
pub(super) fn qualifier_sheets(qualifier: &str) -> Vec<String> {
    let unquoted = qualifier
        .strip_prefix('\'')
        .and_then(|inner| inner.strip_suffix('\''))
        .map(|inner| inner.replace("''", "'"))
        .unwrap_or_else(|| qualifier.to_string());
    unquoted.split(':').map(str::to_string).collect()
}

/// The one A1 formula tokenizer: visits every cell, range, and
/// whole-row/column reference in source order. String literals and
/// structured-reference brackets are skipped, and so is a quoted sheet
/// qualifier no reference follows (`'Q1 Data'!LocalName`): nothing inside
/// one is a reference. A reference must start after a non-identifier
/// character and must not run into an identifier, `(`, or `!`. A reference
/// right after a top-level `[...]` group carries it as its external-workbook
/// prefix. Shared-formula expansion and surgery's anchor remap both walk
/// formulas through here, so they cannot disagree about what a reference is.
pub(super) fn walk_formula_references<'a>(
    formula: &'a str,
    mut visit: impl FnMut(FormulaReference<'a>),
) {
    let mut index = 0usize;
    let mut bracket_depth = 0usize;
    // Where the open top-level `[...]` group started, and the span of the
    // last closed one.
    let mut bracket_start = 0usize;
    let mut closed_group: Option<std::ops::Range<usize>> = None;
    while index < formula.len() {
        let character = formula[index..]
            .chars()
            .next()
            .expect("valid character boundary");
        if character == '"' {
            index += 1;
            while index < formula.len() {
                let next = formula[index..]
                    .chars()
                    .next()
                    .expect("valid character boundary");
                index += next.len_utf8();
                if next == '"' {
                    if formula[index..].starts_with('"') {
                        index += 1;
                    } else {
                        break;
                    }
                }
            }
            continue;
        }
        if character == '\'' && bracket_depth > 0 {
            // Inside a structured reference `'` escapes the next character
            // (`Table1[a']b'#c]` is the header `a]b#c`), so an escaped `]`
            // or `[` never changes the depth.
            index += 1;
            if let Some(escaped) = formula[index..].chars().next() {
                index += escaped.len_utf8();
            }
            continue;
        }
        if character == '[' {
            if bracket_depth == 0 {
                bracket_start = index;
            }
            bracket_depth += 1;
        } else if character == ']' && bracket_depth > 0 {
            bracket_depth -= 1;
            if bracket_depth == 0 {
                closed_group = Some(bracket_start..index + 1);
            }
        } else if bracket_depth == 0 {
            let previous = formula[..index].chars().next_back();
            if previous.is_none_or(|value| !is_identifier_character(value)) {
                if let Some(mut reference) = formula_reference_at(formula, index) {
                    if reference.workbook.is_none() {
                        reference.workbook = closed_group
                            .clone()
                            .filter(|group| group.end == index)
                            .map(|group| &formula[group]);
                    }
                    index = reference.span.end;
                    visit(reference);
                    continue;
                }
            }
            // A quoted sheet qualifier no reference follows
            // (`'Q1 Data'!LocalName`) is skipped whole; any other quote is
            // one character, so an unclosed one cannot hide what follows.
            if character == '\'' {
                let end = quoted_token_end(formula, index);
                if end > index + 1
                    && formula[..end].ends_with('\'')
                    && formula[end..].starts_with('!')
                {
                    index = end + 1;
                    continue;
                }
            }
        }
        index += character.len_utf8();
    }
}

/// The end of the single-quoted token opening at `start` (`''` is an
/// escaped quote inside it), or the formula's end when it never closes.
fn quoted_token_end(formula: &str, start: usize) -> usize {
    let mut index = start + 1;
    while let Some(offset) = formula[index..].find('\'') {
        index += offset + 1;
        if !formula[index..].starts_with('\'') {
            return index;
        }
        index += 1;
    }
    formula.len()
}

/// The `[...]` workbook part of a quoted qualifier (`'[1]Rates'`,
/// `'C:\x\[Book.xlsx]Rates'`), quote excluded. Sheet names cannot contain
/// `[` or `]`, so a bracket marks another workbook.
fn quoted_workbook_prefix(qualifier: &str) -> Option<&str> {
    let inner = qualifier.strip_prefix('\'')?;
    let close = inner.rfind(']')?;
    inner[..close].contains('[').then(|| &inner[..=close])
}

/// The reference starting at `index`, if one does: a cell/range first, then
/// a whole row/column.
fn formula_reference_at(formula: &str, index: usize) -> Option<FormulaReference<'_>> {
    let rest = &formula[index..];
    let ends_cleanly = |length: usize| {
        rest[length..]
            .chars()
            .next()
            .is_none_or(|value| !rejects_reference_after(value))
    };
    fn qualifier(sheet: Option<regex::Match<'_>>) -> Option<&str> {
        sheet.and_then(|sheet| sheet.as_str().strip_suffix('!'))
    }
    if let Some(captures) = A1_REFERENCE.captures(rest) {
        let length = captures.get(0).expect("full regex match").end();
        if ends_cleanly(length) {
            let sheet = qualifier(captures.name("sheet1"));
            return Some(FormulaReference {
                span: index..index + length,
                sheet,
                workbook: sheet.and_then(quoted_workbook_prefix),
                kind: FormulaReferenceKind::Cells(captures),
            });
        }
    }
    let captures = WHOLE_AXIS_REFERENCE.captures(rest)?;
    let length = captures.get(0).expect("full regex match").end();
    let sheet = qualifier(captures.name("sheet"));
    let reference = ends_cleanly(length).then(|| FormulaReference {
        span: index..index + length,
        sheet,
        workbook: sheet.and_then(quoted_workbook_prefix),
        kind: FormulaReferenceKind::WholeAxis(captures),
    })?;
    // Off the grid (`YTD:YOY` sorts past XFD) the endpoints are defined
    // names joined by the range operator, as Excel reads them, not columns.
    reference.axis_band().map(|_| reference)
}

/// Sheet targeted by a single workbook-internal, fully absolute A1 cell or range.
pub(super) fn absolute_name_target(formula: &str) -> Option<String> {
    let reference = formula_reference_at(formula, 0)?;
    let FormulaReferenceKind::Cells(cells) = reference.kind else {
        return None;
    };
    let absolute = |key| {
        cells
            .name(key)
            .is_some_and(|capture| capture.as_str() == "$")
    };
    if reference.span.end != formula.len()
        || reference.workbook.is_some()
        || cells.name("sheet2").is_some()
        || !absolute("row_abs1")
        || !absolute("col_abs1")
        || (cells.name("row2").is_some() && !(absolute("row_abs2") && absolute("col_abs2")))
    {
        return None;
    }
    let (sheet, range) = super::ops::split_sheet_qualified_ref(formula)?;
    super::a1::parse_a1_range(range)?;
    Some(sheet)
}

/// Whether a formula names any cell, range, or whole row/column.
pub(super) fn formula_has_references(formula: &str) -> bool {
    let mut found = false;
    walk_formula_references(formula, |_| found = true);
    found
}

/// Excel copy semantics for A1 references: cells, ranges, and whole
/// rows/columns move by the offset (a whole column only across columns, a
/// whole row only across rows), `$` anchors lock only their own axis, and
/// an endpoint pushed off the sheet becomes `#REF!` (as Excel, LibreOffice,
/// and openpyxl's Translator do). String literals and structured-reference
/// brackets are copied verbatim.
fn rewrite_formula_references(formula: &str, row_offset: i64, column_offset: i64) -> String {
    if row_offset == 0 && column_offset == 0 {
        return formula.to_string();
    }
    let mut output = String::with_capacity(formula.len());
    let mut copied = 0usize;
    walk_formula_references(formula, |reference| {
        output.push_str(&formula[copied..reference.span.start]);
        copied = reference.span.end;
        let captures = match &reference.kind {
            FormulaReferenceKind::Cells(captures) => captures,
            FormulaReferenceKind::WholeAxis(captures) => {
                let part = |name: &str| captures.name(name).map_or("", |value| value.as_str());
                let shifted =
                    if captures.name("col1").is_some() {
                        shift_column(part("col_abs1"), part("col1"), column_offset)
                            .zip(shift_column(part("col_abs2"), part("col2"), column_offset))
                    } else {
                        shift_row(part("row_abs1"), part("row1"), row_offset).zip(shift_row(
                            part("row_abs2"),
                            part("row2"),
                            row_offset,
                        ))
                    };
                output.push_str(part("sheet"));
                match shifted {
                    Some((first, last)) => output.push_str(&format!("{first}:{last}")),
                    None => output.push_str("#REF!"),
                }
                return;
            }
        };
        let string = |name: &str| {
            captures
                .name(name)
                .map(|value| value.as_str())
                .unwrap_or("")
        };
        let first = shift_endpoint(
            string("col_abs1"),
            string("col1"),
            string("row_abs1"),
            string("row1"),
            row_offset,
            column_offset,
        );
        let second = captures.name("col2").and_then(|_| {
            shift_endpoint(
                string("col_abs2"),
                string("col2"),
                string("row_abs2"),
                string("row2"),
                row_offset,
                column_offset,
            )
        });
        output.push_str(string("sheet1"));
        if first.is_none() || (captures.name("col2").is_some() && second.is_none()) {
            output.push_str("#REF!");
        } else {
            output.push_str(first.as_deref().expect("checked above"));
            if let Some(second) = second {
                output.push(':');
                output.push_str(string("sheet2"));
                output.push_str(&second);
            }
        }
    });
    output.push_str(&formula[copied..]);
    output
}

#[cfg(test)]
mod tests {
    #[test]
    fn worksheet_col_specs_become_pixel_widths() {
        let xml = r#"<worksheet>
            <cols>
                <col min="1" max="1" width="13.0" customWidth="1"/>
                <col min="3" max="5" width="21.29" customWidth="1"/>
                <col min="6" max="16384" width="8.43"/>
                <col min="7" max="7"/>
            </cols>
            <sheetData><row r="1"><c r="A1"><v>1</v></c></row></sheetData>
        </worksheet>"#;
        let widths = super::parse_worksheet_column_widths(xml).unwrap();
        // px = width * 7 + 5, rounded; the 16,384-wide blanket spec (a
        // sheet default) and the width-less col are skipped.
        assert_eq!(widths, vec![(1, 96), (3, 154), (4, 154), (5, 154)]);
    }

    use super::*;
    use std::io::Write;

    use rust_xlsxwriter::Workbook;
    use tempfile::tempdir;

    #[test]
    fn missing_workbook_part_is_distinct_from_a_missing_file() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("incomplete.xlsx");
        let mut archive = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        archive
            .start_file("_rels/.rels", zip::write::SimpleFileOptions::default())
            .unwrap();
        archive.write_all(br#"<Relationships/>"#).unwrap();
        archive.finish().unwrap();
        let context = SpreadsheetOperationContext::default();
        assert!(plan_xlsx_stream(&path, &context)
            .unwrap_err()
            .starts_with("GW-IMPORT-XLSX-MISSING-WORKBOOK:"));
        let absent = plan_xlsx_stream(&dir.path().join("absent.xlsx"), &context).unwrap_err();
        assert!(!absent.contains("GW-IMPORT-XLSX-MISSING-WORKBOOK"));
    }

    #[test]
    fn streaming_plan_and_cells_preserve_structure_shared_strings_and_formulas() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("stream.xlsx");
        let file = std::fs::File::create(&path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        let parts = [
            (
                "xl/workbook.xml",
                r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Model" sheetId="1" r:id="rId1"/></sheets><definedNames><definedName name="Input">Model!$A$1</definedName></definedNames></workbook>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                r#"<Relationships><Relationship Id="rId1" Target="worksheets/sheet1.xml"/></Relationships>"#,
            ),
            (
                "xl/sharedStrings.xml",
                r#"<sst><si><t>Hello</t></si></sst>"#,
            ),
            (
                "xl/styles.xml",
                r#"<styleSheet><fonts count="1"><font/></fonts><fills count="1"><fill/></fills><borders count="1"><border/></borders><cellXfs count="2"><xf numFmtId="0"/><xf numFmtId="4"/></cellXfs></styleSheet>"#,
            ),
            (
                "xl/worksheets/sheet1.xml",
                r#"<worksheet><sheetViews><sheetView><pane xSplit="1" ySplit="1" state="frozen"/></sheetView></sheetViews><cols><col min="2" max="2" width="13"/></cols><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c><c><f t="shared" si="7">A1+1</f><v>2</v></c></row><row><c><v>2</v></c><c><f t="shared" si="7"/><v>3</v></c></row><row r="3"><c r="C3" s="1"/></row></sheetData></worksheet>"#,
            ),
        ];
        for (name, xml) in parts {
            zip.start_file(name, options).unwrap();
            zip.write_all(xml.as_bytes()).unwrap();
        }
        zip.finish().unwrap();

        let context = SpreadsheetOperationContext::default();
        let plan = plan_xlsx_stream(&path, &context).unwrap();
        assert_eq!(plan.sheet_names().collect::<Vec<_>>(), vec!["Model"]);
        assert_eq!(plan.workbook_features.named_ranges.len(), 1);
        assert_eq!(plan.workbook_features.freeze_panes["Model"].frozen_rows, 1);
        assert_eq!(plan.workbook_features.column_widths["Model"], vec![(2, 96)]);

        let mut cells = Vec::new();
        stream_xlsx_cells(&path, &plan, &context, &mut |cell| {
            cells.push(cell);
            Ok(())
        })
        .unwrap();
        assert_eq!(cells.len(), 5);
        let a1 = cells
            .iter()
            .find(|cell| cell.row == 1 && cell.column == 1)
            .unwrap();
        assert_eq!(a1.display_value.as_deref(), Some("Hello"));
        let b2 = cells
            .iter()
            .find(|cell| cell.row == 2 && cell.column == 2)
            .unwrap();
        assert_eq!(b2.formula.as_deref(), Some("=A2+1"));
        assert_eq!(b2.value_json, Some(serde_json::json!(3)));
        let a2 = cells
            .iter()
            .find(|cell| cell.row == 2 && cell.column == 1)
            .unwrap();
        assert_eq!(a2.value_json, Some(serde_json::json!(2)));
        let c3 = cells
            .iter()
            .find(|cell| cell.row == 3 && cell.column == 3)
            .unwrap();
        assert_eq!(c3.number_format.as_deref(), Some("#,##0.00"));
    }

    #[test]
    fn xlsx_stream_preserves_error_and_text_value_kinds() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("error-and-text.xlsx");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        for (name, xml) in [
            (
                "xl/workbook.xml",
                r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Kinds" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                r#"<Relationships><Relationship Id="rId1" Target="worksheets/sheet1.xml"/></Relationships>"#,
            ),
            (
                "xl/sharedStrings.xml",
                r#"<sst><si><t>#VALUE!</t></si></sst>"#,
            ),
            (
                "xl/worksheets/sheet1.xml",
                r##"<worksheet><sheetData><row r="1">
                <c r="A1" t="inlineStr"><is><t>#VALUE!</t></is></c>
                <c r="B1" t="e"><v>#VALUE!</v></c>
                <c r="C1" t="str"><f>"#VALUE!"</f><v>#VALUE!</v></c>
                <c r="D1" t="e"><f>1/0</f><v>#DIV/0!</v></c>
                <c r="E1" t="s"><v>0</v></c>
                <c r="F1" t="b"><v>1</v></c>
                <c r="G1"><v>123</v></c>
            </row></sheetData></worksheet>"##,
            ),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(xml.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        let context = SpreadsheetOperationContext::default();
        let plan = plan_xlsx_stream(&path, &context).unwrap();
        let mut cells = Vec::new();
        stream_xlsx_cells(&path, &plan, &context, &mut |cell| {
            cells.push(cell);
            Ok(())
        })
        .unwrap();
        assert_eq!(cells.len(), 7);
        assert_eq!(
            cells
                .iter()
                .map(|cell| cell.value_type.as_deref())
                .collect::<Vec<_>>(),
            vec![
                Some("s"),
                Some("e"),
                Some("s"),
                Some("e"),
                Some("s"),
                Some("b"),
                Some("n")
            ]
        );
        for index in [0, 1, 2, 4] {
            assert_eq!(cells[index].value_json, Some(serde_json::json!("#VALUE!")));
        }
        assert_eq!(cells[1].formula, None);
        assert_eq!(cells[2].formula.as_deref(), Some("=\"#VALUE!\""));
        assert_eq!(cells[3].formula.as_deref(), Some("=1/0"));
    }

    #[test]
    fn reads_frozen_panes_and_scoped_named_ranges() {
        let panes = parse_worksheet_freeze_panes(
            r#"<worksheet><sheetViews><sheetView><pane xSplit="2" ySplit="1" state="frozen"/></sheetView></sheetViews></worksheet>"#,
        )
        .unwrap()
        .unwrap();
        assert_eq!(panes.frozen_rows, 1);
        assert_eq!(panes.frozen_columns, 2);

        let names = parse_workbook_named_ranges(
            r#"<workbook><definedNames><definedName name="Revenue">'Model Sheet'!$B$2:$B$8</definedName><definedName name="LocalRate" localSheetId="1" hidden="1">Inputs!$C$4</definedName></definedNames></workbook>"#,
            &["Model Sheet".to_string(), "Inputs".to_string()],
        )
        .unwrap();
        assert_eq!(names.len(), 2);
        assert_eq!(names[0].target_sheet_name.as_deref(), Some("Model Sheet"));
        assert_eq!(names[1].scope_sheet_name.as_deref(), Some("Inputs"));
        assert!(names[1].hidden);
    }

    #[test]
    fn expands_shared_formula_followers_with_excel_reference_semantics() {
        let formulas = parse_worksheet_formulas(
            r#"<worksheet><sheetData><row r="15">
              <c r="D15"><f t="shared" ref="D15:F15" si="3">D13+D14+$B15+C$2+'Inputs 1'!C3</f><v>63.3</v></c>
              <c r="E15"><f t="shared" si="3"/><v>67.7</v></c>
              <c r="F15"><f t="shared" si="3"/><v>72.5</v></c>
            </row></sheetData></worksheet>"#,
        )
        .unwrap();

        assert_eq!(
            formulas.all.get("D15").map(String::as_str),
            Some("=D13+D14+$B15+C$2+'Inputs 1'!C3")
        );
        assert_eq!(
            formulas.all.get("E15").map(String::as_str),
            Some("=E13+E14+$B15+D$2+'Inputs 1'!D3")
        );
        assert_eq!(
            formulas.all.get("F15").map(String::as_str),
            Some("=F13+F14+$B15+E$2+'Inputs 1'!E3")
        );
        assert!(!formulas.shared_followers.contains_key("D15"));
        assert_eq!(
            formulas.shared_followers.get("E15").map(String::as_str),
            Some("=E13+E14+$B15+D$2+'Inputs 1'!D3")
        );
    }

    #[test]
    fn shared_formula_rewrite_leaves_strings_names_and_structured_refs_alone() {
        assert_eq!(
            shift_shared_formula(r#"IF(A1="B2",DCF_2019,Table1[A1])+LOG10(C1)"#, "A1", "B2")
                .unwrap(),
            r#"=IF(B2="B2",DCF_2019,Table1[A1])+LOG10(D2)"#
        );
    }

    /// The walker reports cell, range, and whole-row/column references with
    /// their sheet qualifier, and nothing inside strings, names, or
    /// structured-reference brackets.
    #[test]
    fn formula_walker_sees_cells_ranges_and_whole_rows_and_columns() {
        let found = |formula: &str| {
            let mut found = Vec::new();
            walk_formula_references(formula, |reference| {
                let kind = match reference.kind {
                    FormulaReferenceKind::Cells(_) => "cells",
                    FormulaReferenceKind::WholeAxis(_) => "axis",
                };
                found.push((
                    formula[reference.span].to_string(),
                    reference.sheet.map(str::to_string),
                    kind,
                ));
            });
            found
        };
        assert_eq!(
            found("SUM(A:A)+COUNT($5:$7)+'My Sheet'!$B:$C+Data!3:3+B2"),
            vec![
                ("A:A".to_string(), None, "axis"),
                ("$5:$7".to_string(), None, "axis"),
                (
                    "'My Sheet'!$B:$C".to_string(),
                    Some("'My Sheet'".to_string()),
                    "axis"
                ),
                ("Data!3:3".to_string(), Some("Data".to_string()), "axis"),
                ("B2".to_string(), None, "cells"),
            ]
        );
        assert_eq!(
            found("Sheet1!$A$1:$B$4"),
            vec![(
                "Sheet1!$A$1:$B$4".to_string(),
                Some("Sheet1".to_string()),
                "cells"
            )]
        );
        for reference_free in [
            "5",
            r#""A:A and B2""#,
            "DCF_2019*2",
            "Table1[A1]+LOG10(7)",
            "TODAY()-1",
        ] {
            assert!(
                !formula_has_references(reference_free),
                "{reference_free} names no cell"
            );
        }
        assert!(formula_has_references("$A:$A"));
        assert!(formula_has_references("AND(A1>5,TRUE)"));
    }

    /// Excel and LibreOffice write non-ASCII sheet names unquoted
    /// (`Übersicht!`, `Données!`, `売上!`) and 3D spans as `First:Last!`: the
    /// qualifier is the whole name or span, never a tail of it, and a span is
    /// one reference, not a whole-axis range plus a cell.
    #[test]
    fn formula_walker_reads_unicode_sheet_names_and_3d_spans() {
        let found = |formula: &str| {
            let mut found = Vec::new();
            walk_formula_references(formula, |reference| {
                let band = reference.axis_band();
                found.push((
                    formula[reference.span].to_string(),
                    reference.sheet.map(str::to_string),
                    band,
                ));
            });
            found
        };
        let one = |text: &str, sheet: &str| vec![(text.to_string(), Some(sheet.to_string()), None)];
        for (formula, sheet) in [
            ("Übersicht!$A$1:$C$9", "Übersicht"),
            ("Données!$A$1", "Données"),
            ("売上!$B$2", "売上"),
            ("Jan:Mar!$B$2", "Jan:Mar"),
            ("'Jan 1:Mar 1'!A1:B2", "'Jan 1:Mar 1'"),
        ] {
            assert_eq!(found(formula), one(formula, sheet), "{formula}");
        }
        assert_eq!(
            found("SUM(Jan:Mar!A:A)+Ventes_2024!$3:$5"),
            vec![
                (
                    "Jan:Mar!A:A".to_string(),
                    Some("Jan:Mar".to_string()),
                    Some(AxisBand::Columns(1, 1))
                ),
                (
                    "Ventes_2024!$3:$5".to_string(),
                    Some("Ventes_2024".to_string()),
                    Some(AxisBand::Rows(3, 5))
                ),
            ]
        );
        // A reference cannot start inside a Unicode identifier.
        assert!(!formula_has_references("éA1+Größe2"));
        assert_eq!(qualifier_sheets("Übersicht"), ["Übersicht"]);
        assert_eq!(qualifier_sheets("Jan:Mar"), ["Jan", "Mar"]);
        assert_eq!(qualifier_sheets("'It''s 1:Q2'"), ["It's 1", "Q2"]);
    }

    /// LibreOffice writes Thai and Indic sheet names unquoted. Their
    /// combining marks (Thai vowel and tone marks, the Devanagari virama and
    /// vowel signs, an NFD diaeresis) are name characters, so the qualifier
    /// is the whole name and the identifier boundary agrees with it.
    #[test]
    fn libreoffice_unquoted_sheet_names_are_qualifiers() {
        // LibreOffice writes these unquoted where Excel would quote them: a
        // name starting with a digit, and word-joining punctuation.
        for (formula, sheet) in [
            ("2024_Budget!$A$5", "2024_Budget"),
            ("1st!A1", "1st"),
            ("Col\u{B7}lecci\u{F3}!$A$1", "Col\u{B7}lecci\u{F3}"),
            (
                "\u{5D3}\u{5D5}\u{5F4}\u{5D7}!$A$1:$A$9",
                "\u{5D3}\u{5D5}\u{5F4}\u{5D7}",
            ),
        ] {
            let mut found = Vec::new();
            walk_formula_references(formula, |reference| {
                found.push((reference.span, reference.sheet));
            });
            assert_eq!(found, [(0..formula.len(), Some(sheet))], "{formula}");
        }
        // The qualifier is copied as written when a follower shifts.
        assert_eq!(
            rewrite_formula_references("=2024_Budget!A5+B1", 1, 0),
            "=2024_Budget!A6+B2"
        );
    }

    #[test]
    fn names_past_the_grid_and_escaped_brackets_are_not_references() {
        // `YTD:YOY` sorts past column XFD: Excel reads two defined names
        // joined by the range operator, so a follower keeps them as written.
        assert_eq!(
            rewrite_formula_references("=SUM(YTD:YOY)+B1", 0, 1),
            "=SUM(YTD:YOY)+C1"
        );
        assert_eq!(
            rewrite_formula_references("=SUM(B:C)+B1", 0, 1),
            "=SUM(C:D)+C1"
        );
        // `'` escapes inside a structured reference: the header `a]b#c`
        // does not close the bracket early or hide what follows.
        assert_eq!(
            rewrite_formula_references("=SUM(Table1[a']b'#c])+B1", 0, 1),
            "=SUM(Table1[a']b'#c])+C1"
        );
        // A stray quote outside a qualifier is one character, not the start
        // of a token that swallows the rest of the formula.
        assert_eq!(
            rewrite_formula_references("=N(\"x\")&Table1[[#Headers],[it''s]]+B1", 0, 1),
            "=N(\"x\")&Table1[[#Headers],[it''s]]+C1"
        );
        assert_eq!(
            rewrite_formula_references("='Q1 Data'!LocalName+A1", 1, 0),
            "='Q1 Data'!LocalName+A2"
        );
    }

    #[test]
    fn combining_marks_belong_to_unquoted_sheet_names() {
        for (formula, sheet) in [
            ("สรุป!$A$1", "สรุป"),
            ("बिक्री!$A$2:$A$10", "बिक्री"),
            ("ข้อมูล!$A$1:$C$9", "ข้อมูล"),
            ("U\u{308}bersicht!A1", "U\u{308}bersicht"),
        ] {
            let mut found = Vec::new();
            walk_formula_references(formula, |reference| {
                found.push((reference.span, reference.sheet));
            });
            assert_eq!(found, [(0..formula.len(), Some(sheet))], "{formula}");
        }
        // A reference cannot start right after a mark, as after a letter.
        assert!(!formula_has_references("ก็A1"));
        assert!(is_name_character('\u{94D}'), "Devanagari virama");
        assert!(is_name_character('\u{E49}'), "Thai tone mark");
        assert!(is_name_character('\u{308}'), "combining diaeresis");
        assert!(!is_name_character('!') && !is_name_character(' '));
        // The ASCII fast path answers exactly what the one class matches.
        for byte in 0u8..=127 {
            let character = char::from(byte);
            let mut buffer = [0u8; 4];
            assert_eq!(
                is_name_character(character),
                NAME_CHARACTER.is_match(character.encode_utf8(&mut buffer)),
                "{character:?}"
            );
        }
    }

    /// A match that runs into `!` is a sheet qualifier, and a quoted
    /// qualifier no reference follows is one token: shared-formula expansion
    /// moves neither. A reference into another workbook carries its prefix
    /// (and still moves like any relative reference).
    #[test]
    fn qualifiers_are_not_references_and_external_prefixes_are_recorded() {
        for (formula, row_offset, column_offset, expected) in [
            ("=SUM(Jan:Mar!#REF!)+B1", 0, 1, "=SUM(Jan:Mar!#REF!)+C1"),
            ("='2023:2024'!#REF!+A1", 1, 0, "='2023:2024'!#REF!+A2"),
            ("='Q1 Data'!LocalName+A1", 1, 0, "='Q1 Data'!LocalName+A2"),
            ("='It''s Q1'!Total+A1", 1, 0, "='It''s Q1'!Total+A2"),
            (
                "=[1]Rates!B2+'[2]Q1 Rates'!C3",
                1,
                0,
                "=[1]Rates!B3+'[2]Q1 Rates'!C4",
            ),
        ] {
            assert_eq!(
                rewrite_formula_references(formula, row_offset, column_offset),
                expected,
                "{formula}"
            );
        }
        let found = |formula: &'static str| {
            let mut found = Vec::new();
            walk_formula_references(formula, |reference| {
                found.push((
                    &formula[reference.span],
                    reference.sheet,
                    reference.workbook,
                ));
            });
            found
        };
        assert_eq!(
            found("[1]Rates!$B$2+Rates!B3+SUM(Table1[Col])+A1"),
            [
                ("Rates!$B$2", Some("Rates"), Some("[1]")),
                ("Rates!B3", Some("Rates"), None),
                ("A1", None, None),
            ]
        );
        assert_eq!(
            found("'[2]Q1 Rates'!B2+'C:\\x\\[Book.xlsx]Rates'!A:A"),
            [
                ("'[2]Q1 Rates'!B2", Some("'[2]Q1 Rates'"), Some("[2]")),
                (
                    "'C:\\x\\[Book.xlsx]Rates'!A:A",
                    Some("'C:\\x\\[Book.xlsx]Rates'"),
                    Some("C:\\x\\[Book.xlsx]")
                ),
            ]
        );
        assert!(found("Jan:Mar!#REF!+'2023:2024'!#REF!").is_empty());
    }

    /// Shared-formula expansion moves relative whole-row/column references
    /// like Excel, LibreOffice, and openpyxl's Translator: a whole column
    /// only across columns, a whole row only across rows, `$` locks its own
    /// endpoint, and an endpoint pushed off the sheet is `#REF!`.
    #[test]
    fn shared_formula_rewrite_shifts_relative_whole_rows_and_columns() {
        assert_eq!(
            rewrite_formula_references("=SUM(A:A)+SUM($2:$3)+B1+Sheet1!C:C", 1, 1),
            "=SUM(B:B)+SUM($2:$3)+C2+Sheet1!D:D"
        );
        assert_eq!(
            rewrite_formula_references("=SUM($A:B)+SUM(2:$3)+SUM(Jan:Mar!4:4)", 2, 1),
            "=SUM($A:C)+SUM(4:$3)+SUM(Jan:Mar!6:6)"
        );
        assert_eq!(
            rewrite_formula_references("=SUM(A:B)+SUM(1:2)+'My Sheet'!C:C", -1, -1),
            "=SUM(#REF!)+SUM(#REF!)+'My Sheet'!B:B"
        );
        assert_eq!(
            rewrite_formula_references("=A1+\"A1\"+Table1[A1]", 0, 0),
            "=A1+\"A1\"+Table1[A1]"
        );
        assert_eq!(rewrite_formula_references("=A1-B1", -1, 0), "=#REF!-#REF!");
    }

    #[test]
    fn missing_shared_master_is_an_error_instead_of_a_silent_constant() {
        let error = parse_worksheet_formulas(
            r#"<worksheet><sheetData><row r="1"><c r="B1"><f t="shared" si="9"/><v>2</v></c></row></sheetData></worksheet>"#,
        )
        .unwrap_err();
        assert!(error.contains("missing master 9"));
    }

    #[test]
    fn workbook_targets_stay_inside_the_package() {
        assert_eq!(
            resolve_workbook_target("worksheets/sheet1.xml").unwrap(),
            "xl/worksheets/sheet1.xml"
        );
        assert_eq!(
            resolve_workbook_target("/xl/worksheets/sheet2.xml").unwrap(),
            "xl/worksheets/sheet2.xml"
        );
        assert!(resolve_workbook_target("../../../outside.xml").is_err());
    }

    #[test]
    fn resolves_custom_and_builtin_number_formats_through_cell_xfs() {
        let styles = r#"<styleSheet>
          <numFmts count="1"><numFmt numFmtId="164" formatCode="0.0%"/></numFmts>
          <cellXfs count="4">
            <xf numFmtId="0"/><xf numFmtId="164" applyNumberFormat="1"/>
            <xf numFmtId="4" applyNumberFormat="1"/>
            <xf numFmtId="14" applyNumberFormat="1"/>
          </cellXfs>
        </styleSheet>"#;
        let style_formats = parse_cell_xf_number_formats(styles).unwrap();
        let formats = parse_worksheet_number_formats(
            r#"<worksheet><sheetData><row r="2">
              <c r="A2"><v>7</v></c><c r="B2" s="1"><v>0.07</v></c>
              <c r="C2" s="2"><v>1234.5</v></c><c r="D2" s="3"><v>46000</v></c>
            </row></sheetData></worksheet>"#,
            &style_formats,
        )
        .unwrap();

        assert!(!formats.contains_key("A2"));
        assert_eq!(formats.get("B2").map(String::as_str), Some("0.0%"));
        assert_eq!(formats.get("C2").map(String::as_str), Some("#,##0.00"));
        assert_eq!(formats.get("D2").map(String::as_str), Some("mm-dd-yy"));
    }

    #[test]
    fn resolves_imported_fills_fonts_borders_and_alignment() {
        let styles = r##"<styleSheet>
          <fonts count="2"><font/><font><b/><i/><u/><color rgb="FF0000FF"/></font></fonts>
          <fills count="3"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill><fill><patternFill patternType="solid"><fgColor rgb="FFFFF2CC"/></patternFill></fill></fills>
          <borders count="2"><border/><border><bottom style="thin"><color rgb="FF112233"/></bottom></border></borders>
          <cellXfs count="2"><xf/><xf fontId="1" fillId="2" borderId="1"><alignment horizontal="center" vertical="center"/></xf></cellXfs>
        </styleSheet>"##;
        let parsed = parse_cell_xf_styles(styles, &OoxmlTheme::default()).unwrap();
        let cells = parse_worksheet_cell_styles(
            r#"<worksheet><sheetData><row r="2"><c r="B2" s="1"><v>7</v></c></row></sheetData></worksheet>"#,
            &parsed,
        )
        .unwrap();
        let style = cells.get("B2").unwrap();
        assert_eq!(style.font_color.as_deref(), Some("#0000FF"));
        assert_eq!(style.bold, Some(true));
        assert_eq!(style.italic, Some(true));
        assert_eq!(style.underline, Some(true));
        assert_eq!(style.fill_color.as_deref(), Some("#FFF2CC"));
        assert_eq!(style.align_h.as_deref(), Some("center"));
        assert_eq!(style.align_v.as_deref(), Some("middle"));
        assert_eq!(
            style
                .borders
                .as_ref()
                .and_then(|borders| borders.bottom.as_ref())
                .map(|edge| (edge.style.as_str(), edge.color.as_str())),
            Some(("thin", "#112233"))
        );
    }

    #[test]
    fn resolves_custom_theme_colors_and_excel_tints_before_projection() {
        let theme = parse_ooxml_theme(
            r#"<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:themeElements><a:clrScheme name="Custom"><a:dk1><a:srgbClr val="111111"/></a:dk1><a:lt1><a:srgbClr val="FAFAFA"/></a:lt1><a:accent1><a:srgbClr val="4472C4"/></a:accent1></a:clrScheme></a:themeElements></a:theme>"#,
        )
        .unwrap();
        let styles = r#"<styleSheet>
          <fonts count="1"><font/></fonts>
          <fills count="3"><fill/><fill/><fill><patternFill patternType="solid"><fgColor theme="4" tint="0.7999816888943144"/></patternFill></fill></fills>
          <borders count="1"><border/></borders>
          <cellXfs count="2"><xf/><xf fillId="2"/></cellXfs>
        </styleSheet>"#;

        let parsed = parse_cell_xf_styles(styles, &theme).unwrap();

        assert_eq!(theme.colors[0], "#FAFAFA");
        assert_eq!(theme.colors[1], "#111111");
        assert_eq!(parsed[1].fill_color.as_deref(), Some("#D9E2F3"));
    }

    #[test]
    fn one_pass_worksheet_metadata_matches_formula_format_style_and_pane_contracts() {
        let style_formats = vec![None, Some("0.0%".to_string())];
        let display_styles = vec![
            SpreadsheetCellStyle::default(),
            SpreadsheetCellStyle {
                bold: Some(true),
                ..SpreadsheetCellStyle::default()
            },
        ];
        let metadata = parse_worksheet_metadata(
            r#"<worksheet>
              <sheetViews><sheetView><pane xSplit="1" ySplit="2" state="frozen"/></sheetView></sheetViews>
              <sheetData><row r="2">
                <c r="A2" s="1"><f>A1*2</f><v>7</v></c>
                <c r="B2"><f t="shared" ref="B2:C2" si="3">A2+1</f><v>8</v></c>
                <c r="C2"><f t="shared" si="3"/><v>9</v></c>
              </row></sheetData>
            </worksheet>"#,
            Some(&style_formats),
            Some(&display_styles),
        )
        .unwrap();

        assert_eq!(
            metadata.formulas.all,
            BTreeMap::from([
                ("A2".to_string(), "=A1*2".to_string()),
                ("B2".to_string(), "=A2+1".to_string()),
                ("C2".to_string(), "=B2+1".to_string()),
            ])
        );
        assert_eq!(
            metadata.number_formats,
            BTreeMap::from([("A2".to_string(), "0.0%".to_string())])
        );
        assert_eq!(metadata.cell_styles["A2"].bold, Some(true));
        assert_eq!(
            metadata.freeze_panes,
            Some(SpreadsheetFreezePanes {
                frozen_rows: 2,
                frozen_columns: 1,
            })
        );
    }

    #[test]
    fn implicit_cell_and_row_positions_feed_every_metadata_projection() {
        let style_formats = vec![None, Some("0.0%".to_string())];
        let display_styles = vec![
            SpreadsheetCellStyle::default(),
            SpreadsheetCellStyle {
                bold: Some(true),
                ..SpreadsheetCellStyle::default()
            },
        ];
        let xml = r#"<worksheet><sheetData>
          <row r="4"><c r="B4"/><c s="1"><f>B4+1</f><v>2</v></c></row>
          <row><c s="1"><f>C4+1</f><v>3</v></c></row>
        </sheetData></worksheet>"#;
        let metadata =
            parse_worksheet_metadata(xml, Some(&style_formats), Some(&display_styles)).unwrap();

        assert_eq!(
            metadata.formulas.all,
            BTreeMap::from([
                ("C4".to_string(), "=B4+1".to_string()),
                ("A5".to_string(), "=C4+1".to_string()),
            ])
        );
        assert_eq!(
            metadata.number_formats,
            BTreeMap::from([
                ("C4".to_string(), "0.0%".to_string()),
                ("A5".to_string(), "0.0%".to_string()),
            ])
        );
        assert_eq!(metadata.cell_styles["C4"].bold, Some(true));
        assert_eq!(metadata.cell_styles["A5"].bold, Some(true));
    }

    #[test]
    fn reads_number_formats_through_package_wiring() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("number-formats.xlsx");
        let file = std::fs::File::create(&path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        let parts = [
            (
                "xl/workbook.xml",
                r#"<workbook xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Inputs &amp; Rates" sheetId="1" r:id="rId7"/></sheets></workbook>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                r#"<Relationships><Relationship Id="rId7" Target="worksheets/sheet3.xml"/></Relationships>"#,
            ),
            (
                "xl/styles.xml",
                r#"<styleSheet><numFmts count="1"><numFmt numFmtId="164" formatCode="0.0%"/></numFmts><cellXfs count="3"><xf numFmtId="0"/><xf numFmtId="164"/><xf numFmtId="4"/></cellXfs></styleSheet>"#,
            ),
            (
                "xl/worksheets/sheet3.xml",
                r#"<worksheet><sheetData><row r="2"><c r="B2" s="1"><v>0.07</v></c><c r="C2" s="2"><v>1234.5</v></c></row></sheetData></worksheet>"#,
            ),
        ];
        for (name, xml) in parts {
            zip.start_file(name, options).unwrap();
            zip.write_all(xml.as_bytes()).unwrap();
        }
        zip.finish().unwrap();

        let formats = read_xlsx_number_format_maps(&path).unwrap();
        let sheet = formats.get("Inputs & Rates").unwrap();
        assert_eq!(sheet.get("B2").map(String::as_str), Some("0.0%"));
        assert_eq!(sheet.get("C2").map(String::as_str), Some("#,##0.00"));

        let integrated = read_xlsx_import_metadata(&path).unwrap();
        let sheet = integrated.number_format_maps.get("Inputs & Rates").unwrap();
        assert_eq!(sheet.get("B2").map(String::as_str), Some("0.0%"));
        assert_eq!(sheet.get("C2").map(String::as_str), Some("#,##0.00"));
    }

    #[test]
    fn integrated_package_import_can_cancel_between_worksheets() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("cancel-between-sheets.xlsx");
        let mut workbook = Workbook::new();
        workbook
            .add_worksheet()
            .set_name("Inputs")
            .unwrap()
            .write_number(0, 0, 1)
            .unwrap();
        workbook
            .add_worksheet()
            .set_name("Forecast")
            .unwrap()
            .write_number(0, 0, 2)
            .unwrap();
        workbook.save(&path).unwrap();

        let mut visited = Vec::new();
        let error = read_xlsx_import_metadata_with_progress(
            &path,
            |sheet_index, sheet_count, sheet_name| {
                visited.push((sheet_index, sheet_count, sheet_name.to_string()));
                if sheet_index == 1 {
                    return Err("Workbench import cancelled.".to_string());
                }
                Ok(())
            },
        )
        .unwrap_err();

        assert_eq!(error, "Workbench import cancelled.");
        assert_eq!(
            visited,
            vec![(0, 2, "Inputs".to_string()), (1, 2, "Forecast".to_string())]
        );
    }

    #[test]
    fn reads_and_expands_shared_formulas_through_package_wiring() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("shared-formulas.xlsx");
        let file = std::fs::File::create(&path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        let parts = [
            (
                "xl/workbook.xml",
                r#"<workbook xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Price &amp; Value" sheetId="1" r:id="rId7"/></sheets></workbook>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                r#"<Relationships><Relationship Id="rId7" Target="worksheets/sheet3.xml"/></Relationships>"#,
            ),
            (
                "xl/worksheets/sheet3.xml",
                r#"<worksheet><sheetData><row r="15"><c r="D15"><f t="shared" ref="D15:F15" si="3">D13+D14</f><v>63.3</v></c><c r="E15"><f t="shared" si="3"/><v>67.7</v></c><c r="F15"><f t="shared" si="3"/><v>72.5</v></c></row></sheetData></worksheet>"#,
            ),
        ];
        for (name, xml) in parts {
            zip.start_file(name, options).unwrap();
            zip.write_all(xml.as_bytes()).unwrap();
        }
        zip.finish().unwrap();

        let formulas = read_xlsx_formula_maps(&path).unwrap();
        let sheet = formulas.get("Price & Value").unwrap();
        assert_eq!(sheet.get("D15").map(String::as_str), Some("=D13+D14"));
        assert_eq!(sheet.get("E15").map(String::as_str), Some("=E13+E14"));
        assert_eq!(sheet.get("F15").map(String::as_str), Some("=F13+F14"));

        let integrated = read_xlsx_import_metadata(&path).unwrap();
        let sheet = integrated.formula_maps.get("Price & Value").unwrap();
        assert_eq!(sheet.get("E15").map(String::as_str), Some("=E13+E14"));

        let shared = read_xlsx_shared_formula_maps(&path).unwrap();
        let sheet = shared.get("Price & Value").unwrap();
        assert!(!sheet.contains_key("D15"));
        assert_eq!(sheet.get("E15").map(String::as_str), Some("=E13+E14"));
        assert_eq!(sheet.get("F15").map(String::as_str), Some("=F13+F14"));
    }

    #[test]
    fn imports_native_xlsx_chart_into_workbench_chart_ir() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("native-chart.xlsx");
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet();
        sheet.set_name("Revenue").unwrap();
        for (row, (label, value)) in [("Q1", 10.0), ("Q2", 14.0), ("Q3", 18.0)]
            .into_iter()
            .enumerate()
        {
            sheet.write_string(row as u32, 0, label).unwrap();
            sheet.write_number(row as u32, 1, value).unwrap();
        }
        let spec = SpreadsheetChartSpec {
            kind: SpreadsheetChartKind::Column,
            placement: None,
            sparkline: None,
            title: Some("Quarterly revenue".to_string()),
            categories: Some("Revenue!$A$1:$A$3".to_string()),
            series: vec![SpreadsheetChartSeries {
                name: Some("Revenue".to_string()),
                values: "Revenue!$B$1:$B$3".to_string(),
                secondary_axis: false,
                line_on_combo: false,
                color: Some("#1F4E79".to_string()),
                point_colors: None,
                data_labels: None,
                waterfall_role: None,
            }],
            x_axis: None,
            y_axis: None,
            y2_axis: None,
            legend: Some(SpreadsheetChartLegend::Bottom),
            style: None,
        };
        let chart =
            crate::spreadsheet::xlsx_chart::xlsx_chart_from_spec(&spec, 480.0, 300.0).unwrap();
        sheet.insert_chart(0, 3, &chart).unwrap();
        workbook.save(&path).unwrap();

        let features = read_xlsx_workbook_features(&path).unwrap();
        assert_eq!(features.charts.len(), 1);
        let imported = &features.charts[0];
        assert_eq!(imported.sheet_name, "Revenue");
        assert_eq!(imported.anchor_cell, "D1");
        assert_eq!(imported.spec.kind, SpreadsheetChartKind::Column);
        assert_eq!(imported.spec.title.as_deref(), Some("Quarterly revenue"));
        assert_eq!(
            imported.spec.categories.as_deref(),
            Some("Revenue!$A$1:$A$3")
        );
        assert_eq!(imported.spec.series[0].values, "Revenue!$B$1:$B$3");
    }

    #[test]
    fn native_chart_import_names_every_feature_it_draws_without() {
        let range =
            |cell: &str| format!("<c:val><c:numRef><c:f>Data!{cell}</c:f></c:numRef></c:val>");
        let xml = format!(
            r#"<c:chartSpace xmlns:c="chart"><c:chart><c:plotArea>
              <c:barChart>
                <c:ser>{bars}<c:trendline/><c:errBars/></c:ser>
                <c:ser><c:val><c:numLit><c:pt idx="0"><c:v>4</c:v></c:pt></c:numLit></c:val></c:ser>
                <c:axId val="1"/><c:axId val="2"/>
              </c:barChart>
              <c:lineChart><c:ser>{line}</c:ser><c:axId val="3"/><c:axId val="4"/></c:lineChart>
              <c:radarChart><c:ser>{radar}</c:ser><c:axId val="1"/><c:axId val="2"/></c:radarChart>
              <c:radarChart/>
            </c:plotArea></c:chart></c:chartSpace>"#,
            bars = range("$B$1:$B$3"),
            line = range("$C$1:$C$3"),
            radar = range("$D$1:$D$3"),
        );

        let (spec, omitted) = parse_native_chart_spec(&xml, &OoxmlTheme::default())
            .unwrap()
            .unwrap();

        assert_eq!(spec.series.len(), 2, "one bar series and the line survive");
        assert_eq!(
            omitted,
            vec![
                NativeChartOmission::PlotType {
                    element: "radarChart".to_string()
                },
                NativeChartOmission::SeriesWithoutCellRange { count: 1 },
                NativeChartOmission::SecondaryAxis {},
                NativeChartOmission::Trendlines {},
                NativeChartOmission::ErrorBars {},
            ]
        );
    }

    #[test]
    fn plots_that_share_their_axes_are_not_a_secondary_axis() {
        let xml = r#"<c:chartSpace xmlns:c="chart"><c:chart><c:plotArea>
          <c:barChart><c:ser><c:val><c:numRef><c:f>Data!$B$1:$B$3</c:f></c:numRef></c:val></c:ser><c:axId val="2"/><c:axId val="1"/></c:barChart>
          <c:lineChart><c:ser><c:val><c:numRef><c:f>Data!$C$1:$C$3</c:f></c:numRef></c:val></c:ser><c:axId val="1"/><c:axId val="2"/></c:lineChart>
        </c:plotArea></c:chart></c:chartSpace>"#;

        let (_, omitted) = parse_native_chart_spec(xml, &OoxmlTheme::default())
            .unwrap()
            .unwrap();

        assert_eq!(omitted, Vec::new());
    }

    #[test]
    fn native_chart_import_preserves_axes_chrome_and_selected_labels() {
        let xml = r#"<c:chartSpace xmlns:c="chart"><c:chart>
          <c:title><c:tx><c:rich><a:p xmlns:a="drawing"><a:r><a:rPr><a:solidFill><a:schemeClr val="accent1"/></a:solidFill></a:rPr><a:t>META's Shares, Down 75%</a:t></a:r><a:r><a:t xml:space="preserve"> From Their Peak, </a:t></a:r><a:r><a:t>Are Now at 2015 Levels</a:t></a:r></a:p></c:rich></c:tx></c:title>
          <c:plotArea>
            <c:lineChart><c:ser><c:tx><c:v>Price</c:v></c:tx><c:spPr><a:ln xmlns:a="drawing"><a:solidFill><a:schemeClr val="accent1"/></a:solidFill></a:ln></c:spPr><c:dLbls><c:dLbl><c:idx val="0"/><c:showVal val="1"/><c:numFmt formatCode="&quot;$&quot;0.00"/></c:dLbl><c:dLbl><c:idx val="1198"/><c:showVal val="1"/></c:dLbl><c:showVal val="0"/></c:dLbls><c:cat><c:strRef><c:f>Data!$A$2:$A$1200</c:f></c:strRef></c:cat><c:val><c:numRef><c:f>Data!$B$2:$B$1200</c:f></c:numRef></c:val></c:ser></c:lineChart>
            <c:dateAx><c:numFmt formatCode="m/d/yyyy"/><c:majorUnit val="1"/><c:majorTimeUnit val="years"/><c:txPr><a:p xmlns:a="drawing"><a:pPr><a:defRPr b="1"><a:solidFill><a:schemeClr val="accent1"/></a:solidFill></a:defRPr></a:pPr></a:p></c:txPr></c:dateAx>
            <c:valAx><c:scaling><c:min val="0"/><c:max val="450"/></c:scaling><c:numFmt formatCode="&quot;$&quot;#,##0"/><c:txPr><a:p xmlns:a="drawing"><a:pPr><a:defRPr b="1"><a:solidFill><a:schemeClr val="accent1"/></a:solidFill></a:defRPr></a:pPr></a:p></c:txPr></c:valAx>
          </c:plotArea>
        </c:chart></c:chartSpace>"#;

        let (spec, omitted) = parse_native_chart_spec(xml, &OoxmlTheme::default())
            .unwrap()
            .unwrap();
        assert_eq!(
            omitted,
            Vec::new(),
            "every feature of this chart is modeled"
        );

        assert_eq!(
            spec.title.as_deref(),
            Some("META's Shares, Down 75% From Their Peak, Are Now at 2015 Levels")
        );
        assert_eq!(spec.series[0].color.as_deref(), Some("#4472C4"));
        assert_eq!(spec.style.as_ref().unwrap().line_markers, Some(false));
        assert!(!spec.series[0].data_labels.as_ref().unwrap().show);
        assert_eq!(
            spec.series[0].data_labels.as_ref().unwrap().points,
            Some(vec![0, 1198])
        );
        assert_eq!(
            spec.series[0]
                .data_labels
                .as_ref()
                .unwrap()
                .num_format
                .as_deref(),
            Some("\"$\"0.00")
        );
        assert!(spec.x_axis.as_ref().unwrap().date_axis);
        assert_eq!(spec.x_axis.as_ref().unwrap().major_unit, Some(1.0));
        assert_eq!(
            spec.x_axis.as_ref().unwrap().major_time_unit,
            Some(SpreadsheetChartDateUnit::Years)
        );
        assert_eq!(spec.x_axis.as_ref().unwrap().font_bold, Some(true));
        assert_eq!(spec.y_axis.as_ref().unwrap().min, Some(0.0));
        assert_eq!(spec.y_axis.as_ref().unwrap().max, Some(450.0));
        assert_eq!(
            spec.y_axis.as_ref().unwrap().num_format.as_deref(),
            Some("\"$\"#,##0")
        );
        assert_eq!(spec.y_axis.as_ref().unwrap().font_bold, Some(true));
        assert_eq!(spec.style.as_ref().unwrap().gridlines, Some(false));
        assert_eq!(
            spec.style.as_ref().unwrap().title_color.as_deref(),
            Some("#4472C4")
        );
        assert_eq!(
            spec.style.as_ref().unwrap().title_align,
            Some(SpreadsheetChartTitleAlign::Center)
        );
    }
}

#[cfg(test)]
mod relationship_identity_tests {
    use super::parse_relationship_targets;
    #[test]
    fn duplicate_relationship_ids_refuse_instead_of_overwriting_targets() {
        let xml = r#"<Relationships><Relationship Id="r1" Target="worksheets/sheet1.xml"/><Relationship Id="r1" Target="worksheets/sheet2.xml"/></Relationships>"#;
        assert!(parse_relationship_targets(xml)
            .unwrap_err()
            .contains("duplicate relationship IDs"));
    }
    #[test]
    fn external_relationships_cannot_hide_a_duplicate_internal_id() {
        for xml in [
            r#"<Relationships><Relationship Id="r1" Target="one"/><Relationship Id="r1" Target="https://synthetic.invalid" TargetMode="External"/></Relationships>"#,
            r#"<Relationships><Relationship Id="r1" Target="https://synthetic.invalid" TargetMode="External"/><Relationship Id="r1" Target="one"/></Relationships>"#,
        ] {
            assert!(parse_relationship_targets(xml).is_err());
        }
    }
}

#[cfg(test)]
mod sheet_descriptor_tests {
    use super::{parse_workbook_sheets, SheetVisibility};
    const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    fn workbook(sheets: &str) -> String {
        format!(r#"<workbook xmlns:r="{REL}"><sheets>{sheets}</sheets></workbook>"#)
    }
    #[test]
    fn incomplete_descriptors_refuse_at_every_position() {
        for invalid in [
            r#"<sheet r:id="r1"/>"#,
            r#"<sheet name="" r:id="r1"/>"#,
            r#"<sheet name="Missing"/>"#,
            r#"<sheet name="Missing" r:id=""/>"#,
            r#"<sheet name="Missing" r:id=" "/>"#,
        ] {
            for index in 0..3 {
                let mut sheets = vec![
                    r#"<sheet name="First" r:id="r1"/>"#,
                    r#"<sheet name="Second" r:id="r2"/>"#,
                ];
                sheets.insert(index, invalid);
                assert!(parse_workbook_sheets(&workbook(&sheets.join(""))).is_err());
            }
        }
    }
    #[test]
    fn valid_names_ids_order_and_visibility_are_preserved() {
        let rows = parse_workbook_sheets(&workbook(r#"<sheet name="A &amp; B" r:id="r1"/><sheet name="隐藏 Ω" r:id="r2" state="hidden"/><sheet name="Very hidden" r:id="r3" state="veryHidden"/>"#)).unwrap();
        assert_eq!(
            rows,
            vec![
                ("A & B".into(), "r1".into(), SheetVisibility::Visible),
                ("隐藏 Ω".into(), "r2".into(), SheetVisibility::Hidden),
                (
                    "Very hidden".into(),
                    "r3".into(),
                    SheetVisibility::VeryHidden
                )
            ]
        );
    }
    #[test]
    fn relationship_prefix_is_not_part_of_identity() {
        for uri in [
            REL,
            "http://purl.oclc.org/ooxml/officeDocument/relationships",
        ] {
            let xml = format!(
                r#"<workbook xmlns:q="{uri}"><sheets><sheet name="Alias" q:id="r1"/></sheets></workbook>"#
            );
            assert_eq!(parse_workbook_sheets(&xml).unwrap()[0].1, "r1");
        }
        let xml = format!(
            r#"<workbook><sheets><sheet xmlns:local="{REL}" name="Local" local:id="r2"/></sheets></workbook>"#
        );
        assert_eq!(parse_workbook_sheets(&xml).unwrap()[0].1, "r2");
    }
    #[test]
    fn wrong_unbound_and_ambiguous_namespaces_refuse() {
        for sheet in [
            r#"<sheet name="Bad" id="r1"/>"#,
            r#"<sheet name="Bad" q:id="r1"/>"#,
            r#"<sheet name="Bad" xmlns:r="urn:wrong" r:id="r1"/>"#,
        ] {
            assert!(parse_workbook_sheets(&workbook(sheet)).is_err());
        }
        let xml = format!(
            r#"<workbook xmlns:r="{REL}" xmlns:q="{REL}"><sheets><sheet name="Bad" r:id="r1" q:id="r2"/></sheets></workbook>"#
        );
        assert!(parse_workbook_sheets(&xml).is_err());
    }
}
