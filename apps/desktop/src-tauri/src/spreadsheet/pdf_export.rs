//! Private print-copy adapter for the existing native Office renderer.
//! No cell values, formulas, dependency sheets, or original files are removed.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use quick_xml::events::{BytesEnd, BytesStart, BytesText, Event};
use quick_xml::name::ResolveResult;
use quick_xml::{NsReader, Writer};
use serde::{Deserialize, Serialize};

use super::a1::{column_label_one_based, parse_a1_range};

pub(crate) const MAX_PDF_SELECTIONS: usize = 12;
pub(crate) const MAX_PDF_PAGES: usize = 200;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PdfSelection {
    pub sheet: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<String>,
}

/// Validated before a target workbook is opened/imported by the agent facade.
pub(crate) fn validate_selections(selections: &[PdfSelection]) -> Result<(), String> {
    if selections.is_empty() || selections.len() > MAX_PDF_SELECTIONS {
        return Err(format!(
            "PDF export requires 1–{MAX_PDF_SELECTIONS} selections."
        ));
    }
    let mut sheets = HashSet::new();
    for selection in selections {
        let trimmed = selection.sheet.trim();
        if trimmed.is_empty() {
            return Err("PDF selections need nonempty, unique sheet names.".into());
        }
        if selection.sheet != trimmed {
            return Err(format!(
                "PDF sheet '{}' has leading or trailing whitespace; sheet names are matched exactly except for case.",
                selection.sheet
            ));
        }
        if !sheets.insert(selection.sheet.to_lowercase()) {
            return Err("PDF selections need nonempty, unique sheet names.".into());
        }
        if let Some(range) = &selection.range {
            absolute_range(range)?;
        }
    }
    Ok(())
}

fn absolute_range(range: &str) -> Result<String, String> {
    static A1: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let valid = A1.get_or_init(|| {
        regex::Regex::new(r"(?i)^\$?[A-Z]{1,3}\$?[1-9][0-9]*(?::\$?[A-Z]{1,3}\$?[1-9][0-9]*)?$")
            .unwrap()
    });
    let Some(((c1, r1), (c2, r2))) =
        parse_a1_range(range.trim()).filter(|_| valid.is_match(range.trim()))
    else {
        return Err(format!(
            "Invalid PDF range '{range}'; use one A1 rectangle such as A1:H40."
        ));
    };
    if c1 > c2 || r1 > r2 || c2 > 16_384 || r2 > 1_048_576 {
        return Err(format!(
            "PDF range '{range}' is reversed or outside worksheet bounds."
        ));
    }
    Ok(format!(
        "${}${r1}:${}${r2}",
        column_label_one_based(c1),
        column_label_one_based(c2)
    ))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PdfPrintCoverage {
    pub sheet: String,
    pub requested_range: Option<String>,
    pub print_area: Option<String>,
    pub scope: &'static str,
}

fn attribute(start: &BytesStart<'_>, name: &[u8]) -> Result<Option<String>, String> {
    for attr in start.attributes() {
        let attr = attr.map_err(|error| error.to_string())?;
        if attr.key.as_ref() == name {
            return quick_xml::escape::unescape(
                std::str::from_utf8(&attr.value).map_err(|error| error.to_string())?,
            )
            .map(|value| Some(value.into_owned()))
            .map_err(|error| error.to_string());
        }
    }
    Ok(None)
}

fn set_attribute(
    start: &BytesStart<'_>,
    name: &str,
    value: &str,
) -> Result<BytesStart<'static>, String> {
    let mut changed = start.to_owned();
    changed.clear_attributes();
    for attr in start.attributes() {
        let attr = attr.map_err(|error| error.to_string())?;
        if attr.key.as_ref() != name.as_bytes() {
            changed.push_attribute(attr);
        }
    }
    changed.push_attribute((name, value));
    Ok(changed)
}

/// Only workbook.xml is rewritten in a throwaway copy. Every sheet part and
/// relationship stays byte-identical, including hidden formula dependencies.
pub(crate) fn prepare_print_copy(
    source: &Path,
    output: &Path,
    selections: &[PdfSelection],
) -> Result<Vec<PdfPrintCoverage>, String> {
    super::date_system::package(source)
        .and_then(|epoch| epoch.require_supported())
        .map_err(|e| e.to_string())?;
    validate_selections(selections)?;
    if source == output {
        return Err("PDF print staging requires a separate private copy.".into());
    }
    let mut archive =
        zip::ZipArchive::new(std::fs::File::open(source).map_err(|error| error.to_string())?)
            .map_err(|error| error.to_string())?;
    let xml = crate::ooxml::zip_text(&mut archive, "xl/workbook.xml")?;
    let (xml, coverage) = selected_workbook_xml(&xml, selections)?;
    drop(archive);
    crate::ooxml::rewrite_zip_with_replacements(
        source,
        output,
        BTreeMap::from([("xl/workbook.xml".into(), xml.into_bytes())]),
    )?;
    Ok(coverage)
}

fn namespace_matches(resolved: &ResolveResult<'_>, expected: &Option<Vec<u8>>) -> bool {
    match (resolved, expected) {
        (ResolveResult::Unbound, None) => true,
        (ResolveResult::Bound(actual), Some(expected)) => actual.as_ref() == expected,
        _ => false,
    }
}

/// The print-area reference for one selection: an explicit range becomes a
/// quoted `'Sheet'!$A$1:$B$2` reference; otherwise the workbook's existing
/// print area for that sheet is reused when one is defined.
fn print_area_ref(
    sheet: &str,
    range: Option<&String>,
    areas: &BTreeMap<usize, String>,
    index: usize,
) -> Result<Option<String>, String> {
    match range {
        Some(range) => Ok(Some(format!(
            "'{}'!{}",
            sheet.replace('\'', "''"),
            absolute_range(range)?
        ))),
        None => Ok(areas.get(&index).cloned()),
    }
}

fn selected_workbook_xml(
    xml: &str,
    selections: &[PdfSelection],
) -> Result<(String, Vec<PdfPrintCoverage>), String> {
    let mut reader = NsReader::from_str(xml);
    let mut sheets = Vec::new();
    let mut areas = BTreeMap::new();
    let mut has_names = false;
    let mut has_views = false;
    let mut prefix = String::new();
    let mut namespace = None;
    let mut pending_area: Option<(usize, String)> = None;
    let mut parents = Vec::<String>::new();
    loop {
        let (resolved, event) = reader
            .read_resolved_event()
            .map_err(|error| error.to_string())?;
        match event {
            Event::Start(ref start) | Event::Empty(ref start) => {
                let empty = matches!(event, Event::Empty(_));
                let local = String::from_utf8_lossy(start.local_name().as_ref()).into_owned();
                if parents.is_empty() {
                    if local != "workbook" {
                        return Err("Expected workbook XML root".into());
                    }
                    namespace = match &resolved {
                        ResolveResult::Bound(ns) => Some(ns.as_ref().to_vec()),
                        ResolveResult::Unbound => None,
                        ResolveResult::Unknown(_) => {
                            return Err("Unresolved workbook namespace".into())
                        }
                    };
                    if let Some(pos) = start.name().as_ref().iter().position(|byte| *byte == b':') {
                        prefix =
                            String::from_utf8_lossy(&start.name().as_ref()[..=pos]).into_owned();
                    }
                }
                let main = namespace_matches(&resolved, &namespace);
                if main {
                    match (parents.as_slice(), local.as_str()) {
                        ([root, container], "sheet")
                            if root == "workbook" && container == "sheets" =>
                        {
                            sheets.push((
                                attribute(start, b"name")?.ok_or("Workbook sheet has no name")?,
                                attribute(start, b"state")?,
                            ))
                        }
                        ([root], "bookViews") if root == "workbook" => has_views = true,
                        ([root], "definedNames") if root == "workbook" => has_names = true,
                        ([root, container], "definedName")
                            if root == "workbook"
                                && container == "definedNames"
                                && !empty
                                && attribute(start, b"name")?.as_deref()
                                    == Some("_xlnm.Print_Area") =>
                        {
                            pending_area = attribute(start, b"localSheetId")?
                                .and_then(|s| s.parse::<usize>().ok())
                                .map(|index| (index, String::new()));
                        }
                        _ => {}
                    }
                }
                if !empty {
                    parents.push(if main { local } else { String::new() });
                }
            }
            Event::Text(_) | Event::GeneralRef(_)
                if parents == ["workbook", "definedNames", "definedName"] =>
            {
                if let Some((_, value)) = &mut pending_area {
                    value.push_str(&crate::ooxml::event_text(&event).map_err(|e| e.to_string())?);
                }
            }
            Event::CData(ref text) if parents == ["workbook", "definedNames", "definedName"] => {
                if let Some((_, value)) = &mut pending_area {
                    value.push_str(std::str::from_utf8(text.as_ref()).map_err(|e| e.to_string())?);
                }
            }
            Event::End(_) => {
                if parents == ["workbook", "definedNames", "definedName"] {
                    if let Some((index, value)) = pending_area
                        .take()
                        .filter(|(_, value)| !value.trim().is_empty())
                    {
                        areas.insert(index, value);
                    }
                }
                parents.pop();
            }
            Event::Eof => break,
            _ => {}
        }
    }
    // Excel sheet names are case-insensitive, and validate_selections already
    // dedupes on the lowercased name: resolve with the same comparison and
    // carry the workbook's canonical spelling for every emitted reference.
    let mut selected: BTreeMap<usize, (&PdfSelection, String)> = BTreeMap::new();
    for selection in selections {
        let wanted = selection.sheet.to_lowercase();
        let (index, canonical) = sheets
            .iter()
            .enumerate()
            .find(|(_, (name, _))| name.to_lowercase() == wanted)
            .map(|(index, (name, _))| (index, name.clone()))
            .ok_or_else(|| {
                format!(
                    "Unknown PDF sheet '{}'; sheet names are matched case-insensitively.",
                    selection.sheet
                )
            })?;
        if sheets[index]
            .1
            .as_deref()
            .is_some_and(|state| state != "visible")
        {
            return Err(format!(
                "PDF selection '{}' is hidden. Unhide it explicitly before exporting.",
                selection.sheet
            ));
        }
        selected.insert(index, (selection, canonical));
    }
    let first = *selected.keys().next().ok_or("PDF selection is empty")?;
    let coverage = selected
        .iter()
        .map(|(index, (selection, sheet))| {
            let print_area = print_area_ref(sheet, selection.range.as_ref(), &areas, *index)?;
            Ok(PdfPrintCoverage {
                sheet: sheet.clone(),
                requested_range: selection.range.clone(),
                scope: if selection.range.is_some() {
                    "explicit_print_area"
                } else if print_area.is_some() {
                    "existing_print_area"
                } else {
                    "worksheet_print_settings"
                },
                print_area,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;

    let mut writer = Writer::new(Vec::new());
    let mut reader = NsReader::from_str(xml);
    let mut sheet_index = 0;
    let mut passed_sheets = false;
    let mut inserted_names = false;
    let mut view_written = false;
    let mut parents = Vec::<String>::new();
    let mut skipped_depth = 0usize;
    let qname = |name: &str| format!("{prefix}{name}");
    // Existing containers may use another prefix and shadow the root's
    // default namespace. Bind every new metadata node in its own scope.
    let bind_namespace = |element: &mut BytesStart<'_>| {
        if let Some(namespace) = &namespace {
            let name = if prefix.is_empty() {
                "xmlns".into()
            } else {
                format!("xmlns:{}", prefix.trim_end_matches(':'))
            };
            element.push_attribute((name.as_str(), String::from_utf8_lossy(namespace).as_ref()));
        }
    };
    let write_names = |writer: &mut Writer<Vec<u8>>, container: bool| -> Result<(), String> {
        if container {
            writer
                .write_event(Event::Start(BytesStart::new(qname("definedNames"))))
                .map_err(|e| e.to_string())?;
        }
        for (index, (selection, sheet)) in &selected {
            if let Some(range) = &selection.range {
                let mut element = BytesStart::new(qname("definedName"));
                let index = index.to_string();
                element.push_attribute(("name", "_xlnm.Print_Area"));
                element.push_attribute(("localSheetId", index.as_str()));
                bind_namespace(&mut element);
                writer
                    .write_event(Event::Start(element))
                    .map_err(|e| e.to_string())?;
                let value = format!("'{}'!{}", sheet.replace('\'', "''"), absolute_range(range)?);
                writer
                    .write_event(Event::Text(BytesText::new(&value)))
                    .map_err(|e| e.to_string())?;
                writer
                    .write_event(Event::End(BytesEnd::new(qname("definedName"))))
                    .map_err(|e| e.to_string())?;
            }
        }
        if container {
            writer
                .write_event(Event::End(BytesEnd::new(qname("definedNames"))))
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    };
    let write_view = |writer: &mut Writer<Vec<u8>>, container: bool| -> Result<(), String> {
        if container {
            writer
                .write_event(Event::Start(BytesStart::new(qname("bookViews"))))
                .map_err(|e| e.to_string())?;
        }
        let mut element = BytesStart::new(qname("workbookView"));
        let first = first.to_string();
        element.push_attribute(("activeTab", first.as_str()));
        element.push_attribute(("firstSheet", first.as_str()));
        bind_namespace(&mut element);
        writer
            .write_event(Event::Empty(element))
            .map_err(|e| e.to_string())?;
        if container {
            writer
                .write_event(Event::End(BytesEnd::new(qname("bookViews"))))
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    };
    loop {
        let (resolved, event) = reader
            .read_resolved_event()
            .map_err(|error| error.to_string())?;
        if skipped_depth > 0 {
            match event {
                Event::Start(_) => skipped_depth += 1,
                Event::End(_) => skipped_depth -= 1,
                Event::Eof => return Err("Unterminated workbook print name".into()),
                _ => {}
            }
            continue;
        }
        let main = namespace_matches(&resolved, &namespace);
        match event {
            Event::Start(ref start) | Event::Empty(ref start) => {
                let empty = matches!(event, Event::Empty(_));
                let local = String::from_utf8_lossy(start.local_name().as_ref()).into_owned();
                let workbook_child = main && parents == ["workbook"];
                if workbook_child
                    && passed_sheets
                    && !has_names
                    && !inserted_names
                    && !matches!(local.as_str(), "functionGroups" | "externalReferences")
                {
                    write_names(&mut writer, true)?;
                    inserted_names = true;
                }
                if workbook_child && local == "sheets" && !has_views {
                    write_view(&mut writer, true)?;
                }
                if workbook_child && local == "bookViews" && empty {
                    write_view(&mut writer, true)?;
                    view_written = true;
                    continue;
                }
                if workbook_child && local == "definedNames" && empty {
                    write_names(&mut writer, true)?;
                    inserted_names = true;
                    continue;
                }
                if main && parents == ["workbook", "definedNames"] && local == "definedName" {
                    // LibreOffice prints a hidden sheet when it retains a
                    // Print_Area. Visibility alone is not a print boundary.
                    let replace = attribute(start, b"localSheetId")?
                        .and_then(|v| v.parse::<usize>().ok())
                        .and_then(|index| selected.get(&index))
                        .is_none_or(|(selection, _)| selection.range.is_some())
                        && matches!(
                            attribute(start, b"name")?.as_deref(),
                            Some("_xlnm.Print_Area" | "_xlnm.Print_Titles")
                        );
                    if replace {
                        if !empty {
                            skipped_depth = 1;
                        }
                        continue;
                    }
                }
                let changed = if main && parents == ["workbook", "sheets"] && local == "sheet" {
                    let value = if selected.contains_key(&sheet_index) {
                        "visible"
                    } else {
                        "hidden"
                    };
                    sheet_index += 1;
                    Some(set_attribute(start, "state", value)?)
                } else if main && parents == ["workbook", "bookViews"] && local == "workbookView" {
                    view_written = true;
                    Some(set_attribute(
                        &set_attribute(start, "activeTab", &first.to_string())?,
                        "firstSheet",
                        &first.to_string(),
                    )?)
                } else {
                    None
                };
                if let Some(changed) = changed {
                    writer
                        .write_event(if empty {
                            Event::Empty(changed)
                        } else {
                            Event::Start(changed)
                        })
                        .map_err(|e| e.to_string())?;
                } else {
                    writer.write_event(event).map_err(|e| e.to_string())?;
                }
                if !empty {
                    parents.push(if main { local } else { String::new() });
                }
            }
            Event::End(_) => {
                if parents == ["workbook", "sheets"] {
                    passed_sheets = true;
                } else if parents == ["workbook", "bookViews"] && !view_written {
                    write_view(&mut writer, false)?;
                } else if parents == ["workbook", "definedNames"] {
                    write_names(&mut writer, false)?;
                    inserted_names = true;
                } else if parents == ["workbook"] && !has_names && !inserted_names {
                    write_names(&mut writer, true)?;
                }
                writer.write_event(event).map_err(|e| e.to_string())?;
                parents.pop();
            }
            Event::Eof => break,
            _ => writer.write_event(event).map_err(|e| e.to_string())?,
        }
    }
    Ok((
        String::from_utf8(writer.into_inner()).map_err(|error| error.to_string())?,
        coverage,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn selection(sheet: &str, range: Option<&str>) -> PdfSelection {
        PdfSelection {
            sheet: sheet.into(),
            range: range.map(Into::into),
        }
    }

    #[test]
    fn nonfirst_selection_sets_active_view_preserves_dependencies_and_clears_unselected_print_names(
    ) {
        let xml = r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheets><sheet name="First" sheetId="1"/><sheet name="O&apos;Brien &amp; Co" sheetId="2"/><sheet name="Dependency" sheetId="3" state="veryHidden"/></sheets><definedNames><definedName name="_xlnm.Print_Area" localSheetId="0">First!$A$1:$Z$90</definedName><definedName name="_xlnm.Print_Area" localSheetId="1">'O''Brien &amp; Co'!$A$1:$Z$90</definedName><definedName name="_xlnm.Print_Titles" localSheetId="1">'O''Brien &amp; Co'!$1:$1</definedName><definedName name="KeepMe">Dependency!$A$1</definedName></definedNames><calcPr calcId="1"/></workbook>"#;
        let (copy, coverage) =
            selected_workbook_xml(xml, &[selection("O'Brien & Co", Some("A2:C6"))]).unwrap();
        assert!(copy.contains(r#"<bookViews><workbookView activeTab="1" firstSheet="1""#));
        assert!(copy.contains(r#"name="First" sheetId="1" state="hidden""#));
        assert!(copy.contains(r#"name="Dependency" sheetId="3" state="hidden""#));
        assert!(copy.contains(r#"name="O&apos;Brien &amp; Co" sheetId="2" state="visible""#));
        assert!(quick_xml::escape::unescape(&copy)
            .unwrap()
            .contains("'O''Brien & Co'!$A$2:$C$6"));
        assert!(!copy.contains("First!$A$1:$Z$90"));
        assert!(copy.contains("Dependency!$A$1"));
        assert!(!copy.contains("_xlnm.Print_Titles"));
        assert_eq!(
            coverage[0].print_area.as_deref(),
            Some("'O''Brien & Co'!$A$2:$C$6")
        );
        assert_eq!(coverage[0].scope, "explicit_print_area");
    }

    #[test]
    fn an_existing_print_area_reads_its_references() {
        // quick-xml reports `&amp;` as an event of its own between the text
        // around it; the print area joins it back.
        let xml = r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheets><sheet name="R&amp;D"/></sheets><definedNames><definedName name="_xlnm.Print_Area" localSheetId="0">'R&amp;D'!$A$1:$B$2</definedName></definedNames></workbook>"#;
        let (_, coverage) = selected_workbook_xml(xml, &[selection("R&D", None)]).unwrap();
        assert_eq!(coverage[0].scope, "existing_print_area");
        assert_eq!(coverage[0].print_area.as_deref(), Some("'R&D'!$A$1:$B$2"));
    }

    #[test]
    fn whole_sheet_keeps_print_settings_and_combined_selection_uses_workbook_order() {
        let xml = r#"<x:workbook xmlns:x="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><x:bookViews/><x:sheets><x:sheet name="First"/><x:sheet name="Second"/></x:sheets><x:definedNames><x:definedName name="_xlnm.Print_Area" localSheetId="0">First!$A$1:$C$3</x:definedName><x:definedName name="_xlnm.Print_Titles" localSheetId="0">First!$1:$1</x:definedName></x:definedNames></x:workbook>"#;
        let (copy, coverage) = selected_workbook_xml(
            xml,
            &[selection("Second", Some("D4:F9")), selection("First", None)],
        )
        .unwrap();
        assert_eq!(
            coverage
                .iter()
                .map(|c| c.sheet.as_str())
                .collect::<Vec<_>>(),
            ["First", "Second"]
        );
        assert_eq!(coverage[0].scope, "existing_print_area");
        assert!(copy.contains("First!$1:$1"));
        assert!(copy.contains("First!$A$1:$C$3"));
        assert!(quick_xml::escape::unescape(&copy)
            .unwrap()
            .contains("'Second'!$D$4:$F$9"));
        assert!(copy.contains(r#"<x:workbookView activeTab="0" firstSheet="0""#));
        let minimal = "<workbook><bookViews><workbookView activeTab=\"0\"/><workbookView activeTab=\"0\"/></bookViews><sheets><sheet name=\"First\"/><sheet name=\"Second\"/></sheets><calcPr/></workbook>";
        let (copy, _) = selected_workbook_xml(minimal, &[selection("Second", Some("A1"))]).unwrap();
        assert_eq!(copy.matches("activeTab=\"1\"").count(), 2);
        assert!(copy.find("<definedNames>").unwrap() < copy.find("<calcPr").unwrap());
    }

    #[test]
    fn invalid_and_hidden_selections_fail_before_printing() {
        for range in [
            "A0", "A$B1", "XFE1", "A1048577", "C3:A1", "A1,C3", "Sheet!A1", "A1:B2:C3",
        ] {
            assert!(
                validate_selections(&[selection("Sheet", Some(range))]).is_err(),
                "{range}"
            );
        }
        assert!(validate_selections(&[]).is_err());
        assert!(
            validate_selections(&[selection("Sheet", None), selection("sheet", None)]).is_err()
        );
        assert!(validate_selections(&[selection("Sheet ", None)])
            .unwrap_err()
            .contains("leading or trailing whitespace"));
        let xml = r#"<workbook><sheets><sheet name="Sheet"/><sheet name="Hidden" state="veryHidden"/></sheets></workbook>"#;
        assert!(selected_workbook_xml(xml, &[selection("Missing", None)])
            .unwrap_err()
            .contains("Unknown"));
        assert!(selected_workbook_xml(xml, &[selection("Hidden", None)])
            .unwrap_err()
            .contains("hidden"));
    }

    #[test]
    fn sheet_names_resolve_case_insensitively_with_canonical_spelling() {
        // validate_selections dedupes case-insensitively, so resolution must
        // match the same way; emitted references use the workbook's spelling.
        let xml =
            r#"<workbook><sheets><sheet name="Summary"/><sheet name="Data"/></sheets></workbook>"#;
        let (copy, coverage) =
            selected_workbook_xml(xml, &[selection("summary", Some("A1:B2"))]).unwrap();
        assert_eq!(coverage[0].sheet, "Summary");
        assert_eq!(
            coverage[0].print_area.as_deref(),
            Some("'Summary'!$A$1:$B$2")
        );
        assert!(quick_xml::escape::unescape(&copy)
            .unwrap()
            .contains("'Summary'!$A$1:$B$2"));
        assert!(
            validate_selections(&[selection("Summary", None), selection("SUMMARY", None)]).is_err()
        );
    }

    #[test]
    fn empty_print_area_and_opaque_extension_lookalikes_do_not_change_scope() {
        let opaque = r#"<extLst><ext uri="test"><other:sheet name="Fake" state="veryHidden"/><other:definedName name="_xlnm.Print_Area" localSheetId="0">Opaque</other:definedName><other:workbookView activeTab="9"/><sheet name="Nested main namespace"/><definedNames><definedName name="_xlnm.Print_Area" localSheetId="0">Nested</definedName></definedNames></ext></extLst>"#;
        let xml = format!(
            r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:other="urn:opaque"><sheets><other:sheet name="Foreign"/><sheet name="Real"/></sheets><definedNames><definedName name="_xlnm.Print_Area" localSheetId="0"/></definedNames>{opaque}</workbook>"#
        );
        let (copy, coverage) = selected_workbook_xml(&xml, &[selection("Real", None)]).unwrap();
        assert_eq!(coverage.len(), 1);
        assert_eq!(coverage[0].scope, "worksheet_print_settings");
        assert!(coverage[0].print_area.is_none());
        assert!(
            copy.contains(opaque),
            "opaque extension XML must pass through untouched"
        );
        assert!(copy.contains(r#"<other:sheet name="Foreign"/>"#));
        assert!(selected_workbook_xml(&xml, &[selection("Fake", None)]).is_err());
        assert!(selected_workbook_xml(&xml, &[selection("Foreign", None)]).is_err());
    }

    #[test]
    fn inserted_metadata_keeps_main_namespace_inside_shadowed_containers() {
        let main = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
        let xml = format!(
            r#"<workbook xmlns="{main}" xmlns:m="{main}"><m:bookViews xmlns="urn:opaque"><keep/></m:bookViews><sheets><sheet name="Real"/></sheets><m:definedNames xmlns="urn:opaque"><keep/></m:definedNames></workbook>"#
        );
        let (copy, _) = selected_workbook_xml(&xml, &[selection("Real", Some("A1:B3"))]).unwrap();
        let mut reader = NsReader::from_str(&copy);
        let mut inserted = 0;
        loop {
            match reader.read_resolved_event().unwrap() {
                (namespace, Event::Start(start) | Event::Empty(start))
                    if matches!(
                        start.local_name().as_ref(),
                        b"definedName" | b"workbookView"
                    ) =>
                {
                    assert!(
                        matches!(namespace, ResolveResult::Bound(ns) if ns.as_ref() == main.as_bytes())
                    );
                    inserted += 1;
                }
                (_, Event::Eof) => break,
                _ => {}
            }
        }
        assert_eq!(inserted, 2);
    }

    #[test]
    fn private_copy_preserves_every_non_workbook_part_and_original_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.xlsx");
        let mut workbook = rust_xlsxwriter::Workbook::new();
        workbook
            .add_worksheet()
            .set_name("First")
            .unwrap()
            .write_number(0, 0, 21)
            .unwrap();
        workbook
            .add_worksheet()
            .set_name("Second")
            .unwrap()
            .write_formula(
                0,
                0,
                rust_xlsxwriter::Formula::new("=First!A1*2").set_result("42"),
            )
            .unwrap();
        workbook.save(&source).unwrap();
        let original = std::fs::read(&source).unwrap();
        let output = dir.path().join("print.xlsx");
        prepare_print_copy(&source, &output, &[selection("Second", Some("A1:B3"))]).unwrap();
        let mut before = zip::ZipArchive::new(std::io::Cursor::new(&original)).unwrap();
        let mut after = zip::ZipArchive::new(std::fs::File::open(&output).unwrap()).unwrap();
        assert_eq!(before.len(), after.len());
        for index in 0..before.len() {
            let mut entry = before.by_index(index).unwrap();
            let name = entry.name().unwrap().into_owned();
            let mut a = Vec::new();
            entry.read_to_end(&mut a).unwrap();
            let mut b = Vec::new();
            after.by_name(&name).unwrap().read_to_end(&mut b).unwrap();
            if name == "xl/workbook.xml" {
                assert_ne!(a, b);
            } else {
                assert_eq!(a, b, "{name}");
            }
        }
        assert_eq!(std::fs::read(&source).unwrap(), original);
    }
}
