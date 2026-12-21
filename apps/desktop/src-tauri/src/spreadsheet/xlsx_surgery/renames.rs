//! Retained references follow renamed sheets.
//!
//! A rename rewrites the model's formulas and charts, but the retained
//! package names sheets in its own formula text too: defined names, rule
//! and validation formulas (x14 ones included), hyperlink targets, chart
//! series, table column formulas, pivot cache sources, and control and
//! shape cell links. Left as written they point at a sheet that no longer
//! exists (`=SUM(Rev)` reads #NAME?). Every formula site [`FORMULA_TEXT`]
//! and [`FORMULA_ATTRIBUTES`] name is rewritten by
//! `rename_sheets_in_formula` (one mapping by sheet identity, so a swap
//! cannot double-apply), splicing only the changed text. A part that cannot
//! be read keeps its bytes and, when it mentions a renamed sheet, is named
//! as a kept anchor, so the export does not claim to be lossless.
//!
//! A sheet deleted since import is part of the same mapping: a reference to
//! it is written in Excel's form for a deleted sheet (`#REF!$A$1`, see
//! `rewrite_sheet_references`), and the parts that changed are logged for
//! the export message. What has no `#REF!` form (a pivot cache's source
//! sheet, a 3D span's end) stays as written and is named as a kept anchor.

use std::borrow::Cow;
use std::collections::BTreeSet;

use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;

use super::anchors::{splice, Edit, LINK_ATTRIBUTES, LINK_ELEMENTS, RULE_FORMULAS};
use super::{attribute_value, KeptAnchor, KeptAnchorWarning, SurgeryResult};
use crate::spreadsheet::ops::SpreadsheetChartSpec;
use crate::storage::spreadsheet_model::{rename_chart_spec_references, rewrite_sheet_references};

/// Elements whose text is a formula, beside [`RULE_FORMULAS`] and the VML
/// cell links ([`LINK_ELEMENTS`]): defined names, a chart's full ranges
/// (`c15:sqref`; a worksheet's `xm:sqref` holds unqualified ranges and is
/// left as it is), and table column formulas.
const FORMULA_TEXT: &[&str] = &[
    "definedName",
    "sqref",
    "calculatedColumnFormula",
    "totalsRowFormula",
];

/// Attributes whose value is a formula, by element local name (`None` =
/// any element), beside the cell links ([`LINK_ATTRIBUTES`]).
const FORMULA_ATTRIBUTES: &[(Option<&str>, &str)] =
    &[(Some("hyperlink"), "location"), (Some("cfvo"), "val")];

/// Attributes whose value is a bare sheet name: a pivot cache's worksheet
/// source, a multiple-consolidation range, and a data consolidation
/// reference. One whose element carries `r:id` names a sheet of another
/// workbook and is left alone.
const SHEET_NAME_ATTRIBUTES: &[(&str, &str)] = &[
    ("worksheetSource", "sheet"),
    ("rangeSet", "sheet"),
    ("dataRef", "sheet"),
];

/// Whether a retained part outside the worksheets and the workbook can
/// carry formula text: charts, pivot cache definitions, tables, form
/// control properties, and drawings (DrawingML and VML).
pub(super) fn carries_formulas(part: &str) -> bool {
    if part.contains("/_rels/") {
        return false;
    }
    super::anchors::is_chart_part(part)
        || part.starts_with("xl/pivotCache/pivotCacheDefinition")
        || part.starts_with("xl/tables/")
        || part.starts_with("xl/ctrlProps/")
        || (part.starts_with("xl/drawings/") && (part.ends_with(".xml") || part.ends_with(".vml")))
}

/// The sheets renamed since import, as (name in the package, current name),
/// and the package sheets deleted since, by their names in the package.
#[derive(Debug, Default)]
pub(super) struct SheetRenames {
    pairs: Vec<(String, String)>,
    deleted: Vec<String>,
}

/// What rewriting retained parts did beyond renaming.
#[derive(Debug, Default)]
pub(super) struct RewriteLog {
    /// Parts where a reference to a deleted sheet now reads `#REF!`.
    pub(super) broken_parts: BTreeSet<String>,
    /// References left as written: unreadable parts that name a renamed or
    /// deleted sheet, pivot chart sources, and deleted-sheet references with
    /// no `#REF!` form.
    pub(super) kept: Vec<KeptAnchorWarning>,
}

impl SheetRenames {
    pub(super) fn new(pairs: Vec<(String, String)>, deleted: Vec<String>) -> Self {
        Self { pairs, deleted }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.pairs.is_empty() && self.deleted.is_empty()
    }

    fn renamed(&self, name: &str) -> Option<&str> {
        let folded = name.to_lowercase();
        self.pairs
            .iter()
            .find(|(old, _)| old.to_lowercase() == folded)
            .map(|(_, new)| new.as_str())
    }

    /// An imported chart spec as the model renamed it, so the chart path
    /// can tell a rename from a chart edit.
    pub(super) fn chart_spec(&self, spec: &mut SpreadsheetChartSpec) {
        if !self.is_empty() {
            rename_chart_spec_references(spec, &self.pairs);
        }
    }

    /// `part`'s `xml` with every formula site renamed, or `None` when
    /// nothing named a renamed or deleted sheet. `xml` may be a worksheet
    /// tail, which closes a root it never opened, or lenient VML.
    pub(super) fn rename_part(
        &self,
        part: &str,
        xml: &str,
        log: &mut RewriteLog,
    ) -> SurgeryResult<Option<String>> {
        if self.is_empty() || !self.may_mention(xml) {
            return Ok(None);
        }
        let mut broken = 0;
        let mut kept = Vec::new();
        let rewritten = rewrite_formula_sites(xml, &mut |site, text| match site {
            Site::Formula => {
                let rewrite = rewrite_sheet_references(text, &self.pairs, &self.deleted);
                broken += rewrite.broken.len();
                kept.extend(
                    rewrite
                        .kept
                        .into_iter()
                        .map(|gone| (gone, text.to_string())),
                );
                rewrite.formula
            }
            Site::SheetName if self.is_deleted(text) => {
                kept.push((text.to_string(), format!("source sheet {text}")));
                None
            }
            Site::SheetName => self.renamed(text).map(str::to_string),
        })?;
        if broken > 0 {
            log.broken_parts.insert(part.to_string());
        }
        log.kept
            .extend(kept.into_iter().map(|(sheet, formula)| KeptAnchorWarning {
                sheet,
                anchor: KeptAnchor::DeletedSheetReference,
                subject: format!("{part} ({formula})"),
            }));
        Ok(rewritten)
    }

    /// [`Self::rename_part`] for a part whose formula text is optional to
    /// the export (a chart, a drawing, …): one that cannot be read keeps its
    /// bytes, named when it mentions a renamed or deleted sheet.
    pub(super) fn rename_optional_part(
        &self,
        part: &str,
        xml: &str,
        log: &mut RewriteLog,
    ) -> Option<String> {
        match self.rename_part(part, xml, log) {
            Ok(renamed) => {
                self.name_pivot_sources(part, xml, &mut log.kept);
                renamed
            }
            Err(error) => {
                if let Some((sheet, anchor)) = self.mentioned(xml) {
                    log.kept.push(KeptAnchorWarning {
                        sheet,
                        anchor,
                        subject: format!("{part} could not be read: {error}"),
                    });
                }
                None
            }
        }
    }

    fn is_deleted(&self, name: &str) -> bool {
        let folded = name.to_lowercase();
        self.deleted
            .iter()
            .any(|sheet| sheet.to_lowercase() == folded)
    }

    /// A pivot chart names its pivot table as `[Book.xlsx]Sheet!PivotTable1`
    /// (`<c:pivotSource><c:name>`), which is not formula text and is not
    /// rewritten: one on a renamed sheet is named as a kept anchor. A part
    /// that cannot be read was already named by the caller.
    fn name_pivot_sources(&self, part: &str, xml: &str, kept: &mut Vec<KeptAnchorWarning>) {
        if self.is_empty() || !xml.contains("pivotSource") {
            return;
        }
        for name in pivot_source_names(xml).unwrap_or_default() {
            if let Some(new) = pivot_table_sheet(&name).and_then(|sheet| self.renamed(&sheet)) {
                kept.push(KeptAnchorWarning {
                    sheet: new.to_string(),
                    anchor: KeptAnchor::RenamedSheetReference,
                    subject: format!("{part} pivot chart source {name}"),
                });
            }
        }
    }

    /// A cheap filter: a part that names no old sheet name anywhere, and
    /// holds no reference that could spell one (`'R&#38;D'!A1`), needs no
    /// parse. Case-folded only when ASCII folding could miss a match.
    fn may_mention(&self, xml: &str) -> bool {
        xml.contains('&')
            || self
                .pairs
                .iter()
                .map(|(old, _)| old)
                .chain(&self.deleted)
                .any(|old| {
                    if old.is_empty() {
                        false
                    } else if old.is_ascii() {
                        let needle = old.to_ascii_lowercase();
                        xml.as_bytes()
                            .windows(needle.len())
                            .any(|window| window.eq_ignore_ascii_case(needle.as_bytes()))
                    } else {
                        xml.to_lowercase().contains(&old.to_lowercase())
                    }
                })
    }

    /// The sheet an unreadable part mentions, as a kept anchor names it: a
    /// renamed sheet by its current name, a deleted one by its old name.
    fn mentioned(&self, xml: &str) -> Option<(String, KeptAnchor)> {
        let folded = xml.to_lowercase();
        let renamed = self
            .pairs
            .iter()
            .find(|(old, _)| folded.contains(&old.to_lowercase()))
            .map(|(_, new)| (new.clone(), KeptAnchor::RenamedSheetReference));
        renamed.or_else(|| {
            self.deleted
                .iter()
                .find(|old| folded.contains(&old.to_lowercase()))
                .map(|old| (old.clone(), KeptAnchor::DeletedSheetReference))
        })
    }
}

/// What a formula site holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Site {
    /// Formula text: a defined name, rule, series, link, ….
    Formula,
    /// A bare sheet name (a pivot cache's worksheet source).
    SheetName,
}

/// `xml` with each formula site's text (unescaped) replaced by what
/// `rewrite` returns for it, splicing only those; `None` when it changed
/// nothing. A formula element holding markup (CDATA, a child) stays as is.
pub(super) fn rewrite_formula_sites(
    xml: &str,
    rewrite: &mut dyn FnMut(Site, &str) -> Option<String>,
) -> SurgeryResult<Option<String>> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().check_end_names = false;
    reader.config_mut().allow_unmatched_ends = true;
    let mut edits: Vec<Edit> = Vec::new();
    // The innermost open formula element: its local name, where its text
    // starts, and whether it holds markup. x14's `<x14:formula1><xm:f>…`
    // keeps its text in the inner one.
    let mut open: Option<(Vec<u8>, usize, bool)> = None;
    loop {
        let before = position(&reader)?;
        match reader.read_event()? {
            Event::Start(element) => {
                rewrite_attributes(xml, &element, rewrite, &mut edits)?;
                let local = element.local_name().as_ref().to_vec();
                if is_formula_element(&local) {
                    open = Some((local, position(&reader)?, false));
                } else if let Some((_, _, nested)) = open.as_mut() {
                    *nested = true;
                }
            }
            Event::Empty(element) => rewrite_attributes(xml, &element, rewrite, &mut edits)?,
            Event::CData(_) => {
                if let Some((_, _, nested)) = open.as_mut() {
                    *nested = true;
                }
            }
            Event::End(element) => {
                let closes = open
                    .as_ref()
                    .is_some_and(|(local, _, _)| local == element.local_name().as_ref());
                if closes {
                    let (_, start, nested) = open.take().expect("checked above");
                    if !nested {
                        let text = quick_xml::escape::unescape(&xml[start..before])?;
                        if let Some(rewritten) = rewrite(Site::Formula, &text) {
                            edits.push((start..before, escape_text(&rewritten)));
                        }
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok((!edits.is_empty()).then(|| splice(xml, edits)))
}

/// The text of every `<c:pivotSource><c:name>` in a chart part.
fn pivot_source_names(xml: &str) -> SurgeryResult<Vec<String>> {
    let mut reader = Reader::from_str(xml);
    let (mut in_source, mut name) = (false, None::<String>);
    let mut names = Vec::new();
    loop {
        match reader.read_event()? {
            Event::Start(element) => match element.local_name().as_ref() {
                b"pivotSource" => in_source = true,
                b"name" if in_source => name = Some(String::new()),
                _ => {}
            },
            event @ (Event::Text(_) | Event::GeneralRef(_)) => {
                if let Some(name) = name.as_mut() {
                    name.push_str(&crate::ooxml::event_text(&event)?);
                }
            }
            Event::End(element) => match element.local_name().as_ref() {
                b"pivotSource" => in_source = false,
                b"name" => names.extend(name.take()),
                _ => {}
            },
            Event::Eof => return Ok(names),
            _ => {}
        }
    }
}

/// The sheet a pivot chart's source names: `[Book.xlsx]Sheet!PivotTable1`,
/// or `'[Book 1.xlsx]My Sheet'!PivotTable1` quoted.
fn pivot_table_sheet(name: &str) -> Option<String> {
    let (location, _table) = name.rsplit_once('!')?;
    let location = match location.strip_prefix('\'') {
        Some(quoted) => quoted.strip_suffix('\'')?.replace("''", "'"),
        None => location.to_string(),
    };
    let sheet = location
        .rsplit_once(']')
        .map_or(location.as_str(), |(_, sheet)| sheet);
    (!sheet.is_empty()).then(|| sheet.to_string())
}

fn rewrite_attributes(
    xml: &str,
    element: &BytesStart<'_>,
    rewrite: &mut dyn FnMut(Site, &str) -> Option<String>,
    edits: &mut Vec<Edit>,
) -> SurgeryResult<()> {
    let element_name = element.local_name();
    let element_name = element_name.as_ref();
    // `r:id` on a pivot or consolidation source points at another workbook.
    let external = element.attributes().flatten().any(|attribute| {
        attribute.key.local_name().as_ref() == b"id" && attribute.key.prefix().is_some()
    });
    for attribute in element.attributes() {
        let attribute = attribute?;
        let key = attribute.key.local_name();
        let key = key.as_ref();
        let site = if LINK_ATTRIBUTES.iter().any(|name| name.as_bytes() == key)
            || FORMULA_ATTRIBUTES.iter().any(|(owner, name)| {
                name.as_bytes() == key && owner.is_none_or(|owner| owner.as_bytes() == element_name)
            }) {
            Site::Formula
        } else if !external
            && SHEET_NAME_ATTRIBUTES
                .iter()
                .any(|(owner, name)| owner.as_bytes() == element_name && name.as_bytes() == key)
        {
            Site::SheetName
        } else {
            continue;
        };
        let Some(rewritten) = rewrite(site, &attribute_value(&attribute)?) else {
            continue;
        };
        let Cow::Borrowed(raw) = &attribute.value else {
            return Err("attribute value is not borrowed from its part".into());
        };
        let start = (raw.as_ptr() as usize)
            .checked_sub(xml.as_ptr() as usize)
            .filter(|start| *start > 0 && start + raw.len() <= xml.len())
            .ok_or("attribute value lies outside its part")?;
        let quote = xml.as_bytes()[start - 1];
        edits.push((
            start..start + raw.len(),
            escape_attribute(&rewritten, quote),
        ));
    }
    Ok(())
}

fn is_formula_element(local: &[u8]) -> bool {
    RULE_FORMULAS.contains(&local)
        || FORMULA_TEXT.iter().any(|name| name.as_bytes() == local)
        || LINK_ELEMENTS.iter().any(|name| name.as_bytes() == local)
}

fn position(reader: &Reader<&[u8]>) -> SurgeryResult<usize> {
    usize::try_from(reader.buffer_position()).map_err(|_| "part is too large to address".into())
}

/// Element text as Excel writes formulas: only `&`, `<` and `>` escaped.
fn escape_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// An attribute value inside the quote character that delimits it.
fn escape_attribute(value: &str, quote: u8) -> String {
    let escaped = escape_text(value);
    match quote {
        b'\'' => escaped.replace('\'', "&apos;"),
        _ => escaped.replace('"', "&quot;"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn renames(pairs: &[(&str, &str)]) -> SheetRenames {
        SheetRenames::new(
            pairs
                .iter()
                .map(|(old, new)| (old.to_string(), new.to_string()))
                .collect(),
            Vec::new(),
        )
    }

    impl SheetRenames {
        /// `rename_part` on a part whose log the test does not read.
        fn rename_text(&self, xml: &str) -> SurgeryResult<Option<String>> {
            self.rename_part("xl/test.xml", xml, &mut RewriteLog::default())
        }
    }

    #[test]
    fn every_formula_site_follows_a_rename_and_nothing_else_moves() {
        let data = renames(&[("Data", "Data 2024")]);
        let tail = "</sheetData><conditionalFormatting sqref=\"B1\"><cfRule type=\"expression\">\
            <formula>Data!$A$1&gt;3</formula></cfRule><cfRule type=\"dataBar\"><dataBar>\
            <cfvo type=\"formula\" val=\"Data!$B$1\"/></dataBar></cfRule></conditionalFormatting>\
            <dataValidations><dataValidation sqref=\"C1\"><formula1>Data!$A$1:$A$2</formula1>\
            <formula2>&quot;Data!A1&quot;</formula2></dataValidation></dataValidations>\
            <hyperlinks><hyperlink ref=\"D1\" location=\"Data!A1\" display=\"Data!A1\"/>\
            <hyperlink ref=\"D2\" location='Data!A2'/></hyperlinks>\
            <extLst><ext><x14:dataValidations><x14:dataValidation><x14:formula1>\
            <xm:f>Data!$C$1:$C$9</xm:f></x14:formula1><xm:sqref>E1</xm:sqref>\
            </x14:dataValidation></x14:dataValidations></ext></extLst></worksheet>";
        let renamed = data.rename_text(tail).unwrap().unwrap();
        assert_eq!(
            renamed,
            "</sheetData><conditionalFormatting sqref=\"B1\"><cfRule type=\"expression\">\
            <formula>'Data 2024'!$A$1&gt;3</formula></cfRule><cfRule type=\"dataBar\"><dataBar>\
            <cfvo type=\"formula\" val=\"'Data 2024'!$B$1\"/></dataBar></cfRule></conditionalFormatting>\
            <dataValidations><dataValidation sqref=\"C1\"><formula1>'Data 2024'!$A$1:$A$2</formula1>\
            <formula2>&quot;Data!A1&quot;</formula2></dataValidation></dataValidations>\
            <hyperlinks><hyperlink ref=\"D1\" location=\"'Data 2024'!A1\" display=\"Data!A1\"/>\
            <hyperlink ref=\"D2\" location='&apos;Data 2024&apos;!A2'/></hyperlinks>\
            <extLst><ext><x14:dataValidations><x14:dataValidation><x14:formula1>\
            <xm:f>'Data 2024'!$C$1:$C$9</xm:f></x14:formula1><xm:sqref>E1</xm:sqref>\
            </x14:dataValidation></x14:dataValidations></ext></extLst></worksheet>"
        );
        assert_eq!(
            data.rename_text("<a><formula>Other!A1</formula></a>")
                .unwrap(),
            None
        );
        // Excel and openpyxl may spell a name with references: `R&#38;D`.
        let entities = renames(&[("R&D", "R&D 2026")]);
        assert_eq!(
            entities
                .rename_text("<definedName name=\"Rev\">'R&#38;D'!$A$5:$A$6</definedName>")
                .unwrap()
                .as_deref(),
            Some("<definedName name=\"Rev\">'R&amp;D 2026'!$A$5:$A$6</definedName>")
        );
        assert_eq!(renames(&[]).rename_text(tail).unwrap(), None);

        let sources = renames(&[("Data", "Inputs")]);
        let pivot = "<pivotCacheDefinition><cacheSource type=\"worksheet\">\
            <worksheetSource ref=\"A1:B9\" sheet=\"data\"/></cacheSource></pivotCacheDefinition>";
        assert!(sources
            .rename_text(pivot)
            .unwrap()
            .unwrap()
            .contains("sheet=\"Inputs\""));
        let chart = "<c:chartSpace><c:ser><c:val><c:numRef><c:f>Data!$B$2:$B$9</c:f>\
            </c:numRef></c:val><c:extLst><c:ext><c15:fullRef><c15:sqref>Data!$B$2:$B$20\
            </c15:sqref></c15:fullRef></c:ext></c:extLst></c:ser></c:chartSpace>";
        let chart = sources.rename_text(chart).unwrap().unwrap();
        assert!(chart.contains("<c:f>Inputs!$B$2:$B$9</c:f>"), "{chart}");
        assert!(
            chart.contains("<c15:sqref>Inputs!$B$2:$B$20</c15:sqref>"),
            "{chart}"
        );
        let links = "<xml><x:ClientData><x:FmlaLink>Data!$A$1</x:FmlaLink><br></x:ClientData>\
            <formControlPr fmlaRange=\"Data!$A$1:$A$3\"/><xdr:sp textlink=\"$A$1\"/></xml>";
        let links = sources.rename_text(links).unwrap().unwrap();
        assert!(
            links.contains("<x:FmlaLink>Inputs!$A$1</x:FmlaLink>"),
            "{links}"
        );
        assert!(links.contains("fmlaRange=\"Inputs!$A$1:$A$3\""), "{links}");
        assert!(links.contains("textlink=\"$A$1\""), "{links}");
    }

    /// A pivot cache or consolidation source that carries `r:id` names a
    /// sheet in another workbook: renaming a local sheet of the same name
    /// must not retarget it. A multiple-consolidation `rangeSet` names a
    /// local sheet like `worksheetSource` does.
    #[test]
    fn only_this_workbooks_sheets_follow_a_rename_in_pivot_sources() {
        let data = renames(&[("Data", "Inputs")]);
        let external = "<pivotCacheDefinition xmlns:r=\"r\"><cacheSource type=\"worksheet\">\
            <worksheetSource ref=\"A1:B9\" sheet=\"Data\" r:id=\"rId1\"/></cacheSource>\
            <x:dataRef sheet=\"Data\" ref=\"A1:A3\" r:id=\"rId2\"/></pivotCacheDefinition>";
        assert_eq!(data.rename_text(external).unwrap(), None);
        let consolidation = "<cacheSource type=\"consolidation\"><consolidation><rangeSets>\
            <rangeSet ref=\"A1:B3\" sheet=\"Data\"/><rangeSet ref=\"A1:B3\" sheet=\"Other\"/>\
            </rangeSets></consolidation></cacheSource>";
        assert_eq!(
            data.rename_text(consolidation).unwrap().as_deref(),
            Some(
                "<cacheSource type=\"consolidation\"><consolidation><rangeSets>\
                 <rangeSet ref=\"A1:B3\" sheet=\"Inputs\"/><rangeSet ref=\"A1:B3\" sheet=\"Other\"/>\
                 </rangeSets></consolidation></cacheSource>"
            )
        );
    }

    /// A pivot chart names its pivot table as `[Book.xlsx]Sheet!PivotTable1`,
    /// which is not formula text. When that sheet was renamed the chart is
    /// named as a kept anchor instead of the export claiming to be lossless.
    #[test]
    fn a_pivot_chart_on_a_renamed_sheet_is_named_as_kept() {
        let data = renames(&[("My Data", "Inputs")]);
        let chart = |name: &str| {
            format!(
                "<c:chartSpace xmlns:c=\"c\"><c:pivotSource><c:name>{name}</c:name>\
                 <c:fmtId val=\"0\"/></c:pivotSource><c:chart/></c:chartSpace>"
            )
        };
        for name in [
            "[Book.xlsx]My Data!PivotTable1",
            "'[Book 1.xlsx]My Data'!PivotTable1",
            "[Book.xlsx]my data!PivotTable1",
        ] {
            let mut log = RewriteLog::default();
            data.rename_optional_part("xl/charts/chart1.xml", &chart(name), &mut log);
            let kept = log.kept;
            assert_eq!(kept.len(), 1, "{name}: {kept:?}");
            assert_eq!(kept[0].anchor, KeptAnchor::RenamedSheetReference);
            assert_eq!(kept[0].sheet, "Inputs");
            assert!(kept[0].subject.contains(name), "{kept:?}");
        }
        for name in [
            "[My Data.xlsx]Summary!PivotTable1",
            "[Book.xlsx]Other!PivotTable1",
        ] {
            let mut log = RewriteLog::default();
            data.rename_optional_part("xl/charts/chart1.xml", &chart(name), &mut log);
            assert!(log.kept.is_empty(), "{name}: {:?}", log.kept);
        }
    }

    /// A deleted sheet's references read `#REF!` at every formula site and
    /// the part is logged; a pivot cache's source sheet has no such form, so
    /// it stays and is named.
    #[test]
    fn references_to_a_deleted_sheet_read_ref_errors_and_the_part_is_logged() {
        let deleted = SheetRenames::new(
            vec![("Old".to_string(), "New".to_string())],
            vec!["Data".to_string()],
        );
        let mut log = RewriteLog::default();
        let workbook = "<definedNames><definedName name=\"Rev\">Data!$A$1:$A$2</definedName>\
            <definedName name=\"Keep\">Old!$A$1</definedName></definedNames>";
        assert_eq!(
            deleted
                .rename_part("xl/workbook.xml", workbook, &mut log)
                .unwrap()
                .as_deref(),
            Some(
                "<definedNames><definedName name=\"Rev\">#REF!$A$1:$A$2</definedName>\
                 <definedName name=\"Keep\">New!$A$1</definedName></definedNames>"
            )
        );
        let pivot = "<cacheSource type=\"worksheet\"><worksheetSource ref=\"A1:B9\" \
            sheet=\"Data\"/></cacheSource>";
        assert_eq!(
            deleted
                .rename_part("xl/pivotCache/pivotCacheDefinition1.xml", pivot, &mut log)
                .unwrap(),
            None
        );
        assert_eq!(
            log.broken_parts.into_iter().collect::<Vec<_>>(),
            ["xl/workbook.xml"]
        );
        assert_eq!(
            log.kept,
            [KeptAnchorWarning {
                sheet: "Data".into(),
                anchor: KeptAnchor::DeletedSheetReference,
                subject: "xl/pivotCache/pivotCacheDefinition1.xml (source sheet Data)".into(),
            }]
        );
    }

    #[test]
    fn an_unreadable_part_keeps_its_bytes_and_is_named_only_when_it_mentions_a_rename() {
        let data = renames(&[("Data", "Inputs")]);
        let mut log = RewriteLog::default();
        assert_eq!(
            data.rename_optional_part("xl/drawings/vmlDrawing1.vml", "<a b=\"Data!A1>", &mut log),
            None
        );
        let kept = log.kept;
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert_eq!(kept[0].anchor, KeptAnchor::RenamedSheetReference);
        assert_eq!(kept[0].sheet, "Inputs");
        let mut none = RewriteLog::default();
        data.rename_optional_part("xl/drawings/vmlDrawing2.vml", "<a b=\"Other!A1>", &mut none);
        assert!(none.kept.is_empty());
        // A deleted sheet is named by the name the part still uses.
        let deleted = SheetRenames::new(Vec::new(), vec!["Data".to_string()]);
        let mut log = RewriteLog::default();
        deleted.rename_optional_part("xl/drawings/vmlDrawing1.vml", "<a b=\"Data!A1>", &mut log);
        assert_eq!(log.kept.len(), 1, "{:?}", log.kept);
        assert_eq!(log.kept[0].anchor, KeptAnchor::DeletedSheetReference);
        assert_eq!(log.kept[0].sheet, "Data");
        assert!(carries_formulas("xl/charts/chart3.xml"));
        assert!(carries_formulas("xl/drawings/vmlDrawing1.vml"));
        assert!(!carries_formulas("xl/drawings/_rels/drawing1.xml.rels"));
        assert!(!carries_formulas("xl/externalLinks/externalLink1.xml"));
        assert!(!carries_formulas("xl/sharedStrings.xml"));
    }
}
