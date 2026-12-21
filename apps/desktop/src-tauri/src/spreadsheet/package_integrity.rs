//! Read-only, file-level workbook preservation checks. This inspects the saved
//! OOXML, not the live calculation model: a successful save is not proof that
//! formulas kept their caches or that a third-party writer kept opaque charts.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use serde_json::{json, Value};

use super::xlsx_manifest::{MovedSourceSheet, SourceStructure};
use crate::ooxml::{zip_names, zip_text, zip_text_optional};

const SAMPLE_LIMIT: usize = 20;
const CACHE_NUMBER_TOLERANCE: f64 = 1e-12;

#[derive(Debug, Clone)]
struct FormulaCache {
    kind: String,
    value: String,
}

impl FormulaCache {
    fn matches(&self, other: &Self) -> bool {
        self.matches_with_tolerance(other, CACHE_NUMBER_TOLERANCE)
    }

    fn matches_with_tolerance(&self, other: &Self, tolerance: f64) -> bool {
        if self.kind != other.kind {
            return false;
        }
        if self.kind == "n" {
            if let (Ok(a), Ok(b)) = (self.value.parse::<f64>(), other.value.parse::<f64>()) {
                if a.is_finite() && b.is_finite() {
                    return (a - b).abs() <= tolerance * a.abs().max(b.abs()).max(1.0);
                }
            }
        }
        self.value == other.value
    }
}

#[derive(Debug, Default)]
pub(crate) struct WorkbookPackageIntegrity {
    sheets: BTreeSet<String>,
    formula_cells: BTreeSet<(String, String)>,
    formula_caches: BTreeMap<(String, String), FormulaCache>,
    scalar_cells: BTreeMap<(String, String), FormulaCache>,
    /// Formula text per sheet, in document order, for cells that carry
    /// their own text (shared-formula followers do not).
    sheet_formulas: BTreeMap<String, Vec<(String, String)>>,
    missing_caches: BTreeSet<(String, String)>,
    empty_string_caches: usize,
    errors: BTreeMap<(String, String), String>,
    part_names: BTreeSet<String>,
    preserved_parts: BTreeSet<String>,
    /// Chart placements a reader of the file sees (drawing anchors), not
    /// chart parts: a deleted placement keeps its part.
    chart_count: usize,
    extended_chart_count: usize,
    recorded_calculation_limits: Vec<Value>,
    /// SHA-256 of the file, which a later export's `source_structure`
    /// names its source by.
    sha256: String,
    /// Where this export moved the cells of the package it was patched
    /// from, as its manifest records.
    source_structure: Option<SourceStructure>,
}

impl WorkbookPackageIntegrity {
    /// Formula text per sheet name, as saved.
    pub(crate) fn sheet_formulas(&self) -> &BTreeMap<String, Vec<(String, String)>> {
        &self.sheet_formulas
    }

    /// Every part name in the package.
    pub(crate) fn part_names(&self) -> &BTreeSet<String> {
        &self.part_names
    }

    pub(crate) fn has_macros(&self) -> bool {
        self.preserved_parts.contains(MACRO_PROJECT_PART)
    }

    /// XML parts (relationships excluded) under one feature prefix.
    pub(crate) fn feature_part_count(&self, prefix: &str) -> usize {
        debug_assert!(FEATURE_PART_PREFIXES.contains(&prefix));
        self.preserved_parts
            .iter()
            .filter(|name| {
                name.starts_with(prefix) && name.ends_with(".xml") && !name.contains("/_rels/")
            })
            .count()
    }

    #[cfg(test)]
    pub(crate) fn assert_unchanged_formula_caches_except_volatile(&self, baseline: &Self) {
        for (cell, before) in &baseline.formula_caches {
            let formula = baseline
                .sheet_formulas
                .get(&cell.0)
                .and_then(|formulas| formulas.iter().find(|(address, _)| address == &cell.1))
                .map(|(_, formula)| formula.to_ascii_uppercase())
                .unwrap_or_default();
            if formula.contains("TODAY(")
                || formula.contains("NOW(")
                || formula.contains("RAND(")
                || formula.contains("RANDBETWEEN(")
            {
                continue;
            }
            assert!(
                self.formula_caches
                    .get(cell)
                    .is_some_and(|after| after.matches(before)),
                "unchanged formula cache drift at {}!{}",
                cell.0,
                cell.1
            );
        }
    }

    pub(crate) fn summary(&self) -> Value {
        json!({
            "formulaCount": self.formula_cells.len(),
            "scalarCellCount": self.scalar_cells.len(),
            "missingFormulaCacheCount": self.missing_caches.len(),
            "missingFormulaCaches": cell_samples(self.missing_caches.iter()),
            "emptyStringFormulaCacheCount": self.empty_string_caches,
            "cachedErrorCount": self.errors.len(),
            "cachedErrors": error_samples(self.errors.iter()),
            "chartCount": self.chart_count,
            "extendedChartCount": self.extended_chart_count,
            "preservedPartCount": self.preserved_parts.len(),
            "recordedCalculationLimitCount": self.recorded_calculation_limits.len(),
            "recordedCalculationLimits": self.recorded_calculation_limits.iter().take(SAMPLE_LIMIT).collect::<Vec<_>>(),
            "calculationFreshness": "not_verified",
            "sampleLimit": SAMPLE_LIMIT,
            "scope": "Saved scalar values, formula caches and package features; cached values are not recalculated or validated as current, and task coverage is not checked. Empty typed string results count as valid caches."
        })
    }

    /// The baseline with each cell at the address this workbook holds it,
    /// plus the baseline cells a structural edit deleted. `None` unless this
    /// workbook's manifest records how an in-place export moved the cells of
    /// exactly `baseline` (same bytes): rows or columns inserted or deleted,
    /// sheets renamed.
    fn moved_baseline(&self, baseline: &Self) -> Option<(Self, BTreeSet<(String, String)>)> {
        let structure = self
            .source_structure
            .as_ref()
            .filter(|structure| structure.source_sha256 == baseline.sha256)?;
        let moved: BTreeMap<&str, &MovedSourceSheet> = structure
            .sheets
            .iter()
            .map(|sheet| (sheet.source.as_str(), sheet))
            .collect();
        let mut deleted = BTreeSet::new();
        let mut cell = |key: &(String, String)| match moved.get(key.0.as_str()) {
            None => Some(key.clone()),
            Some(sheet) => {
                let current = sheet.forward(&key.1);
                if current.is_none() {
                    deleted.insert(key.clone());
                }
                current.map(|cell| (sheet.current.clone(), cell))
            }
        };
        let moved_baseline = Self {
            sheets: baseline
                .sheets
                .iter()
                .map(|name| {
                    moved
                        .get(name.as_str())
                        .map_or(name, |sheet| &sheet.current)
                })
                .cloned()
                .collect(),
            formula_cells: baseline
                .formula_cells
                .iter()
                .filter_map(&mut cell)
                .collect(),
            formula_caches: baseline
                .formula_caches
                .iter()
                .filter_map(|(key, cache)| Some((cell(key)?, cache.clone())))
                .collect(),
            scalar_cells: baseline
                .scalar_cells
                .iter()
                .filter_map(|(key, value)| Some((cell(key)?, value.clone())))
                .collect(),
            missing_caches: baseline
                .missing_caches
                .iter()
                .filter_map(&mut cell)
                .collect(),
            errors: baseline
                .errors
                .iter()
                .filter_map(|(key, code)| Some((cell(key)?, code.clone())))
                .collect(),
            preserved_parts: baseline.preserved_parts.clone(),
            ..Self::default()
        };
        Some((moved_baseline, deleted))
    }

    /// Baseline comparison uses sheet names and cell addresses. When this
    /// workbook records how an in-place export moved the baseline's cells
    /// (see `moved_baseline`), each baseline cell is compared at its moved
    /// address and the cells a structural edit deleted are review evidence.
    /// Otherwise a structural rewrite must review the reported differences;
    /// it must not silently waive them just because a workbook can be opened.
    ///
    /// `ok` fails on damage only: dropped parts, missing sheets, removed
    /// formulas, lost caches, new errors, and results that became text.
    /// Any other changed result is what an edited input does to its
    /// dependents (a recalculated value, a blank-guard formula that now
    /// holds a number, a repaired error), so it is review evidence
    /// (`reviewRequired`), never a failure: failing it made correct edits
    /// fail verification.
    pub(crate) fn compare(&self, baseline: &Self) -> Value {
        let moved = self.moved_baseline(baseline);
        let structural_mapping = match (&moved, &self.source_structure) {
            (Some(_), _) => "applied",
            (None, Some(_)) => "baseline_not_source",
            (None, None) => "not_recorded",
        };
        let (aligned, structurally_deleted) = match &moved {
            Some((aligned, deleted)) => (aligned, deleted.iter().collect::<Vec<_>>()),
            None => (baseline, Vec::new()),
        };
        let dropped_parts: Vec<_> = aligned
            .preserved_parts
            .difference(&self.preserved_parts)
            .collect();
        let missing_sheets: Vec<_> = aligned.sheets.difference(&self.sheets).collect();
        let removed_formulas: Vec<_> = aligned
            .formula_cells
            .difference(&self.formula_cells)
            .collect();
        let lost_caches: Vec<_> = self
            .missing_caches
            .iter()
            .filter(|cell| {
                aligned.formula_cells.contains(*cell) && !aligned.missing_caches.contains(*cell)
            })
            .collect();
        let new_errors: Vec<_> = self
            .errors
            .iter()
            .filter(|(cell, code)| aligned.errors.get(*cell) != Some(*code))
            .collect();
        let mut changed_caches: Vec<_> = self
            .formula_caches
            .iter()
            .filter_map(|(cell, current)| {
                let before = aligned.formula_caches.get(cell)?;
                (!current.matches(before)).then_some((cell, before, current))
            })
            .collect();
        // Sample results that became text first, then other type changes,
        // then same-type values, so the damage is never hidden behind many
        // recalculated numbers or fills on an earlier sheet or cell. The
        // sort is stable: (sheet, cell) order holds within each group.
        changed_caches.sort_by_key(|(_, before, current)| {
            (!became_text(before, current), before.kind == current.kind)
        });
        let changed_cache_types = changed_caches
            .iter()
            .filter(|(_, before, current)| before.kind != current.kind)
            .count();
        let changed_to_text = changed_caches
            .iter()
            .filter(|(_, before, current)| became_text(before, current))
            .count();
        let changed_scalars: Vec<_> = aligned
            .scalar_cells
            .iter()
            .filter(|(cell, before)| {
                self.scalar_cells
                    .get(*cell)
                    // Constants never recalculate. Formula-cache tolerance
                    // would hide cents changing on large monetary inputs.
                    .is_none_or(|after| !after.matches_with_tolerance(before, 0.0))
            })
            .collect();
        let added_scalars: Vec<_> = self
            .scalar_cells
            .keys()
            .filter(|cell| !aligned.scalar_cells.contains_key(*cell))
            .collect();
        let removed_scalars = changed_scalars
            .iter()
            .filter(|(cell, _)| !self.scalar_cells.contains_key(*cell))
            .count();
        let changed_scalar_types = changed_scalars
            .iter()
            .filter(|(cell, before)| {
                self.scalar_cells
                    .get(*cell)
                    .is_some_and(|after| after.kind != before.kind)
            })
            .count();
        let ok = dropped_parts.is_empty()
            && missing_sheets.is_empty()
            && removed_formulas.is_empty()
            && lost_caches.is_empty()
            && new_errors.is_empty()
            && changed_to_text == 0;
        json!({
            "ok": ok,
            "baseline": baseline.summary(),
            "current": self.summary(),
            "droppedPartCount": dropped_parts.len(),
            "droppedParts": dropped_parts.iter().take(SAMPLE_LIMIT).collect::<Vec<_>>(),
            "missingSheetCount": missing_sheets.len(),
            "missingSheets": missing_sheets.iter().take(SAMPLE_LIMIT).collect::<Vec<_>>(),
            "removedFormulaCount": removed_formulas.len(),
            "removedFormulas": cell_samples(removed_formulas.into_iter()),
            "lostFormulaCacheCount": lost_caches.len(),
            "lostFormulaCaches": cell_samples(lost_caches.into_iter()),
            "newCachedErrorCount": new_errors.len(),
            "newCachedErrors": error_samples(new_errors.into_iter()),
            "reviewRequired": !changed_caches.is_empty() || !changed_scalars.is_empty() || !added_scalars.is_empty() || !structurally_deleted.is_empty(),
            "structuralMapping": structural_mapping,
            "structurallyDeletedCount": structurally_deleted.len(),
            "structurallyDeleted": cell_samples(structurally_deleted.into_iter()),
            "changedScalarCount": changed_scalars.len(),
            "changedScalarTypeCount": changed_scalar_types,
            "removedScalarCount": removed_scalars,
            "addedScalarCount": added_scalars.len(),
            "addedScalars": cell_samples(added_scalars.into_iter()),
            "changedScalars": changed_scalars.iter().take(SAMPLE_LIMIT).map(|((sheet, cell), before)| {
                let after = self.scalar_cells.get(&(sheet.clone(), cell.clone()));
                json!({"sheet": sheet, "cell": cell,
                    "before": {"type": before.kind, "value": before.value},
                    "after": after.map(|after| json!({"type": after.kind, "value": after.value}))})
            }).collect::<Vec<_>>(),
            "changedFormulaCacheCount": changed_caches.len(),
            "changedFormulaCacheTypeCount": changed_cache_types,
            "changedToTextFormulaCacheCount": changed_to_text,
            "changedFormulaCaches": changed_caches.iter().take(SAMPLE_LIMIT).map(|((sheet, cell), before, current)| json!({
                "sheet": sheet, "cell": cell,
                "before": {"type": before.kind, "value": before.value},
                "after": {"type": current.kind, "value": current.value}
            })).collect::<Vec<_>>(),
            "cacheNumberTolerance": CACHE_NUMBER_TOLERANCE,
            "scope": "Compares scalar values/types, retained feature part names and formula caches at the same sheet name and cell address. When this workbook's manifest records how an in-place export moved the cells of exactly baselinePath (rows or columns inserted or deleted, sheets renamed), each baseline cell is compared at its moved address (structuralMapping: applied) and baseline cells in deleted rows or columns are listed in structurallyDeleted for review; otherwise (not_recorded, or baseline_not_source when the record names another file) a structural edit shows as removed formulas and shifted values. Numeric caches use absolute/relative tolerance; types and text are exact. ok fails on dropped parts, missing sheets, removed formulas, lost caches, new cached errors, and formula results that became text (a number, boolean or cached error that now holds text, including a blank). Every scalar change, addition or removal and every other changed formula result sets reviewRequired without failing ok; callers must compare these against the requested edits. Samples list results that became text first, then other type changes, then same-type values. Every difference needs review, including intentional edits, recalculation, deletions, renames, or shifted ranges. This does not identify intended edits or prove financial correctness, freshness, chart appearance, or task completion."
        })
    }
}

/// A formula result that became text: a number a reader relied on is now a
/// label, placeholder or blank, or an error is hidden behind
/// `IFERROR(..., "")`. The reverse (a blank-guard or "Unavailable" formula
/// that now holds a number, a lookup error that now finds its data) is what
/// a historical update does, so it is review evidence. A result that became
/// an error is judged as a new error.
fn became_text(before: &FormulaCache, current: &FormulaCache) -> bool {
    current.kind == "str" && before.kind != "str"
}

fn cell_samples<'a>(cells: impl Iterator<Item = &'a (String, String)>) -> Vec<Value> {
    cells
        .take(SAMPLE_LIMIT)
        .map(|(sheet, cell)| json!({"sheet": sheet, "cell": cell}))
        .collect()
}

fn error_samples<'a>(
    cells: impl Iterator<Item = (&'a (String, String), &'a String)>,
) -> Vec<Value> {
    cells
        .take(SAMPLE_LIMIT)
        .map(|((sheet, cell), error)| json!({"sheet": sheet, "cell": cell, "error": error}))
        .collect()
}

pub(crate) const TABLE_PARTS: &str = "xl/tables/";
pub(crate) const PIVOT_TABLE_PARTS: &str = "xl/pivotTables/";
pub(crate) const PIVOT_CACHE_PARTS: &str = "xl/pivotCache/";
const MACRO_PROJECT_PART: &str = "xl/vbaProject.bin";

/// Parts that hold a package's wiring or its cells. Every workbook writer
/// regenerates them from the model, so one that a rebuilt file lacks (or
/// names differently) is not a feature the user lost.
const STRUCTURAL_PARTS: [&str; 10] = [
    "[Content_Types].xml",
    "_rels/.rels",
    "docProps/app.xml",
    "docProps/core.xml",
    "xl/workbook.xml",
    "xl/_rels/workbook.xml.rels",
    "xl/styles.xml",
    "xl/sharedStrings.xml",
    // Volatile: any legitimate edit must invalidate it.
    "xl/calcChain.xml",
    // Flags on formulas, which the rebuild writes itself.
    "xl/metadata.xml",
];

const STRUCTURAL_PART_PREFIXES: [&str; 4] = [
    "xl/worksheets/",
    "xl/theme/",
    // A printer driver's device blob; page setup lives in the worksheet.
    "xl/printerSettings/",
    "docProps/thumbnail",
];

/// Feature families a consent prompt counts ("2 charts") or names by what
/// is there ("form controls"), by part-name prefix.
const FEATURE_PART_PREFIXES: [&str; 10] = [
    "xl/charts/",
    "xl/drawings/",
    "xl/media/",
    PIVOT_TABLE_PARTS,
    PIVOT_CACHE_PARTS,
    TABLE_PARTS,
    "xl/embeddings/",
    "xl/externalLinks/",
    "xl/ctrlProps/",
    "customXml/",
];

/// Further families named by presence alone: part-name prefixes, then the
/// plain name a consent prompt shows for any part under them.
const NAMED_PART_FAMILIES: [(&[&str], &str); 9] = [
    (
        &["xl/comments", "xl/threadedComments/", "xl/persons/"],
        "comments and notes",
    ),
    (&["xl/slicers/", "xl/slicerCaches/"], "slicers"),
    (&["xl/timelines/", "xl/timelineCaches/"], "timelines"),
    (&["xl/model/"], "data model"),
    (
        &["xl/connections.xml", "xl/queryTables/"],
        "data connections",
    ),
    (&["xl/activeX/"], "ActiveX controls"),
    (&["xl/chartsheets/"], "chart sheets"),
    (&["xl/macrosheets/", "xl/dialogsheets/"], "macro sheets"),
    (&["docProps/custom.xml"], "custom document properties"),
];

/// The original's own notes. The import never models them, and a rebuild
/// writes only the notes GlassWork added, so these parts are lost even when
/// the rebuilt file carries a part of the same name.
const OWN_NOTES_PART_PREFIX: &str = "xl/comments";

/// Whether a part holds something of the user's that a rebuild could lose.
/// Everything that is not package structure counts, known family or not: a
/// part this module has no name for is still the user's, and a rebuild that
/// drops it must say so.
fn is_preserved_feature_part(name: &str) -> bool {
    let structural = STRUCTURAL_PARTS.contains(&name)
        || STRUCTURAL_PART_PREFIXES
            .iter()
            .any(|prefix| name.starts_with(prefix));
    !structural && !name.ends_with('/')
}

/// Whether `plain_feature_names` has a family name for this part.
fn has_family_name(name: &str) -> bool {
    name == MACRO_PROJECT_PART
        || FEATURE_PART_PREFIXES
            .iter()
            .chain(
                NAMED_PART_FAMILIES
                    .iter()
                    .flat_map(|(prefixes, _)| *prefixes),
            )
            .any(|prefix| name.starts_with(prefix))
}

/// Plain names for what a set of feature parts holds, derived from the part
/// names alone: "2 charts", "pivot table data", "macros (VBA)". Every
/// consent surface shows these words; the part names ride beside them.
/// A non-empty list of feature parts always yields at least one name: parts
/// of no known family are counted as "other workbook parts".
pub(crate) fn plain_feature_names(parts: &[String]) -> Vec<String> {
    let under = |prefix: &'static str| parts.iter().filter(move |name| name.starts_with(prefix));
    let named = |prefix: &'static str, stem: &str| {
        under(prefix)
            .filter(|name| {
                let file = &name[prefix.len()..];
                file.starts_with(stem) && file.ends_with(".xml") && !file.contains('/')
            })
            .count()
    };
    // A count when the family's main parts are there, else the family name
    // for whatever supporting part is (styles, relationships, caches).
    let family =
        |count: usize, one: &str, many: &str, prefix: &'static str, parts: &str| match count {
            0 => under(prefix).next().map(|_| parts.to_string()),
            1 => Some(format!("1 {one}")),
            count => Some(format!("{count} {many}")),
        };
    let present =
        |prefix: &'static str, label: &str| under(prefix).next().map(|_| label.to_string());
    let pivot_tables = named(PIVOT_TABLE_PARTS, "pivotTable");
    [
        family(
            named("xl/charts/", "chart"),
            "chart",
            "charts",
            "xl/charts/",
            "chart parts",
        ),
        family(
            pivot_tables,
            "pivot table",
            "pivot tables",
            PIVOT_TABLE_PARTS,
            "pivot table parts",
        ),
        // A pivot table's cache is part of that table; alone, it is data.
        (pivot_tables == 0)
            .then(|| present(PIVOT_CACHE_PARTS, "pivot table data"))
            .flatten(),
        family(
            named(TABLE_PARTS, "table"),
            "table",
            "tables",
            TABLE_PARTS,
            "table parts",
        ),
        match under("xl/media/").count() {
            0 => None,
            1 => Some("1 image".to_string()),
            count => Some(format!("{count} images")),
        },
        present("xl/drawings/", "shapes and drawings"),
        present("xl/embeddings/", "embedded objects"),
        present("xl/externalLinks/", "links to other workbooks"),
        present("xl/ctrlProps/", "form controls"),
        parts
            .iter()
            .any(|name| name == MACRO_PROJECT_PART)
            .then(|| "macros (VBA)".to_string()),
        present("customXml/", "custom XML data"),
    ]
    .into_iter()
    .chain(NAMED_PART_FAMILIES.iter().map(|(prefixes, label)| {
        parts
            .iter()
            .any(|name| prefixes.iter().any(|prefix| name.starts_with(prefix)))
            .then(|| label.to_string())
    }))
    .chain([
        match parts.iter().filter(|name| !has_family_name(name)).count() {
            0 => None,
            1 => Some("1 other workbook part".to_string()),
            count => Some(format!("{count} other workbook parts")),
        },
    ])
    .flatten()
    .collect()
}

/// Feature parts of `baseline` that `current` no longer carries, by part
/// name, plus the original's own notes: what a rebuild dropped from a
/// retained original. A legacy retained
/// original that is not a ZIP package has no parts to drop.
pub(crate) fn dropped_feature_parts(
    baseline: &Path,
    current: &Path,
) -> Result<Vec<String>, String> {
    let feature_parts = |path: &Path| -> Result<BTreeSet<String>, String> {
        let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
        let mut archive = match zip::ZipArchive::new(file) {
            Ok(archive) => archive,
            Err(zip::result::ZipError::InvalidArchive(_)) => return Ok(BTreeSet::new()),
            Err(error) => return Err(error.to_string()),
        };
        Ok(zip_names(&mut archive)?
            .into_iter()
            .filter(|name| is_preserved_feature_part(name))
            .collect())
    };
    let current = feature_parts(current)?;
    Ok(feature_parts(baseline)?
        .into_iter()
        .filter(|name| !current.contains(name) || name.starts_with(OWN_NOTES_PART_PREFIX))
        .collect())
}

/// Worksheet content a rebuild can lose without dropping any package part:
/// (element, singular, plural). The elements sit inside `xl/worksheets/`
/// parts, which both packages hold, so [`dropped_feature_parts`] cannot
/// see them.
const SHEET_FEATURES: [(&[u8], &str, &str); 6] = [
    (b"mergeCell", "merged range", "merged ranges"),
    (
        b"conditionalFormatting",
        "conditional format",
        "conditional formats",
    ),
    (b"dataValidation", "data validation", "data validations"),
    (b"hyperlink", "hyperlink", "hyperlinks"),
    (b"autoFilter", "filter", "filters"),
    (b"sheetProtection", "protected sheet", "protected sheets"),
];

/// Plain names ("2 merged ranges") for worksheet features `baseline` holds
/// and `current` holds fewer of. Measured across every worksheet part of
/// both packages, like the dropped parts: nothing here assumes what the
/// rebuilt writer writes.
pub(crate) fn dropped_sheet_features(
    baseline: &Path,
    current: &Path,
) -> Result<Vec<String>, String> {
    let counts = |path: &Path| -> Result<[usize; SHEET_FEATURES.len()], String> {
        let mut counts = [0; SHEET_FEATURES.len()];
        let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
        let mut archive = match zip::ZipArchive::new(file) {
            Ok(archive) => archive,
            Err(zip::result::ZipError::InvalidArchive(_)) => return Ok(counts),
            Err(error) => return Err(error.to_string()),
        };
        for name in zip_names(&mut archive)? {
            if !name.starts_with("xl/worksheets/") || !name.ends_with(".xml") {
                continue;
            }
            let mut xml = String::new();
            std::io::Read::read_to_string(
                &mut archive.by_name(&name).map_err(|error| error.to_string())?,
                &mut xml,
            )
            .map_err(|error| error.to_string())?;
            let mut reader = Reader::from_str(&xml);
            loop {
                match reader.read_event().map_err(|error| error.to_string())? {
                    Event::Start(tag) | Event::Empty(tag) => {
                        let local = tag.local_name();
                        if let Some(at) = SHEET_FEATURES
                            .iter()
                            .position(|(element, _, _)| local.as_ref() == *element)
                        {
                            counts[at] += 1;
                        }
                    }
                    Event::Eof => break,
                    _ => {}
                }
            }
        }
        Ok(counts)
    };
    let (before, after) = (counts(baseline)?, counts(current)?);
    Ok(SHEET_FEATURES
        .iter()
        .zip(before.iter().zip(after))
        .filter_map(|((_, one, many), (before, after))| {
            let lost = before.saturating_sub(after);
            (lost > 0).then(|| format!("{lost} {}", if lost == 1 { one } else { many }))
        })
        .collect())
}

/// Display strings from saved numeric scalars/caches and their actual formats.
/// Never hydrates or recalculates a live model; this proves a saved display,
/// not cache freshness, formula correctness or task completeness.
pub(crate) fn saved_number_displays(
    path: &Path,
) -> Result<BTreeMap<(String, String), String>, String> {
    let package = inspect_workbook_integrity(path)?;
    let formats = super::read_xlsx_number_format_maps(path)?;
    let mut result = BTreeMap::new();
    for ((sheet, cell), saved) in package
        .scalar_cells
        .iter()
        .chain(package.formula_caches.iter())
    {
        if saved.kind != "n" {
            continue;
        }
        let Some(format) = formats.get(sheet).and_then(|cells| cells.get(cell)) else {
            continue;
        };
        let Ok(value) = saved.value.parse::<f64>() else {
            continue;
        };
        if !value.is_finite() {
            continue;
        }
        if let Some(display) = crate::calc::format_number_with_code(value, format) {
            result.insert((sheet.clone(), cell.clone()), display);
        }
    }
    Ok(result)
}

pub(crate) fn inspect_workbook_integrity(path: &Path) -> Result<WorkbookPackageIntegrity, String> {
    let mut archive = super::package_budget::open_package(
        path,
        &super::operation::SpreadsheetOperationContext::default(),
    )?;
    let mut result = WorkbookPackageIntegrity {
        sha256: super::xlsx_manifest::file_sha256(path)
            .map_err(|error| crate::utils::describe_read_error(&error))?,
        ..WorkbookPackageIntegrity::default()
    };
    for name in zip_names(&mut archive)? {
        if is_preserved_feature_part(&name) {
            result.preserved_parts.insert(name.clone());
        }
        result.part_names.insert(name);
    }
    let workbook = zip_text(&mut archive, "xl/workbook.xml")?;
    let targets = relationship_targets(&zip_text(&mut archive, "xl/_rels/workbook.xml.rels")?)?;
    for attrs in element_attributes(&workbook, b"sheet")? {
        let name = attrs.get("name").ok_or("Workbook sheet is missing name")?;
        let id = attrs
            .get("id")
            .ok_or("Workbook sheet is missing relationship id")?;
        let (_, target) = targets
            .get(id)
            .ok_or("Workbook sheet relationship is missing")?;
        let part = super::xlsx_import::resolve_workbook_target(target)?;
        result.sheets.insert(name.clone());
        scan_sheet(&zip_text(&mut archive, &part)?, name, &mut result)?;
        count_chart_placements(&mut archive, &part, &mut result)?;
    }
    // Shared-string indices are package-local, so compare their text, never
    // the numeric index. Reuse the importer's bounded spool and rich-text rules.
    if result
        .formula_caches
        .values()
        .chain(result.scalar_cells.values())
        .any(|cache| cache.kind == "s")
    {
        let mut strings = super::xlsx_import::SharedStringStore::read_from_archive(
            &mut archive,
            &super::operation::SpreadsheetOperationContext::default(),
        )?;
        for cache in result
            .formula_caches
            .values_mut()
            .chain(result.scalar_cells.values_mut())
            .filter(|cache| cache.kind == "s")
        {
            let index = cache
                .value
                .parse::<usize>()
                .map_err(|error| error.to_string())?;
            cache.value = strings.get(index)?;
            cache.kind = "str".into();
        }
    }
    if let Some(manifest) =
        super::xlsx_manifest::read_xlsx_manifest(path).map_err(|error| error.to_string())?
    {
        // A record that does not parse is no record: cells are then
        // compared at their own addresses, the strict direction.
        result.source_structure = manifest
            .get(super::xlsx_manifest::SOURCE_STRUCTURE_KEY)
            .and_then(|record| serde_json::from_value(record.clone()).ok());
        if let Some(diagnostics) = manifest["diagnostics"].as_array() {
            result.recorded_calculation_limits = diagnostics
                .iter()
                .filter(|diagnostic| {
                    diagnostic["message"].as_str().is_some_and(|message| {
                        crate::calc::engine_private_failure_markers()
                            .iter()
                            .any(|marker| message.contains(marker.as_str()))
                    })
                })
                .cloned()
                .collect();
        }
    }
    Ok(result)
}

fn attributes(tag: &BytesStart<'_>) -> Result<BTreeMap<String, String>, String> {
    tag.attributes()
        .map(|attribute| {
            let attribute = attribute.map_err(|error| error.to_string())?;
            Ok((
                String::from_utf8_lossy(attribute.key.local_name().as_ref()).into_owned(),
                quick_xml::escape::unescape(&String::from_utf8_lossy(&attribute.value))
                    .map_err(|error| error.to_string())?
                    .into_owned(),
            ))
        })
        .collect()
}

fn element_attributes(xml: &str, name: &[u8]) -> Result<Vec<BTreeMap<String, String>>, String> {
    let mut result = Vec::new();
    let mut reader = Reader::from_str(xml);
    loop {
        match reader.read_event().map_err(|error| error.to_string())? {
            Event::Start(tag) | Event::Empty(tag) if tag.local_name().as_ref() == name => {
                result.push(attributes(&tag)?)
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(result)
}

/// Relationship id -> (type, target) of one relationships part.
fn relationship_targets(xml: &str) -> Result<BTreeMap<String, (String, String)>, String> {
    Ok(element_attributes(xml, b"Relationship")?
        .into_iter()
        .filter(|attrs| {
            !attrs
                .get("TargetMode")
                .is_some_and(|mode| mode.eq_ignore_ascii_case("external"))
        })
        .filter_map(|mut attrs| {
            Some((
                attrs.remove("Id")?,
                (
                    attrs.remove("Type").unwrap_or_default(),
                    attrs.remove("Target")?,
                ),
            ))
        })
        .collect())
}

/// Count the chart placements a sheet's drawings show: every drawing
/// element with a chart relationship, classified by that relationship's
/// type (`…/chart` or the modern `…/chartEx`).
fn count_chart_placements<R: std::io::Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
    sheet_part: &str,
    result: &mut WorkbookPackageIntegrity,
) -> Result<(), String> {
    let Some(sheet_rels) = zip_text_optional(
        archive,
        &super::xlsx_import::relationships_part_name(sheet_part)?,
    )?
    else {
        return Ok(());
    };
    for (kind, target) in relationship_targets(&sheet_rels)?.into_values() {
        if !kind.ends_with("/drawing") {
            continue;
        }
        let drawing = super::xlsx_import::resolve_part_target(sheet_part, &target)?;
        let Some(drawing_rels) = zip_text_optional(
            archive,
            &super::xlsx_import::relationships_part_name(&drawing)?,
        )?
        else {
            continue;
        };
        let chart_kinds = relationship_targets(&drawing_rels)?;
        for attrs in element_attributes(&zip_text(archive, &drawing)?, b"chart")? {
            match attrs.get("id").and_then(|id| chart_kinds.get(id)) {
                Some((kind, _)) if kind.ends_with("/chartEx") => result.extended_chart_count += 1,
                Some((kind, _)) if kind.ends_with("/chart") => result.chart_count += 1,
                _ => {}
            }
        }
    }
    Ok(())
}

#[derive(Default)]
struct Cell {
    address: String,
    kind: String,
    formula: bool,
    formula_text: String,
    value: String,
    has_value: bool,
}

fn scan_sheet(xml: &str, sheet: &str, result: &mut WorkbookPackageIntegrity) -> Result<(), String> {
    let mut reader = Reader::from_str(xml);
    // The importer's tracker: an omitted `c@r`/`row@r` is implied by order.
    let mut position = super::xlsx_import::WorksheetPosition::default();
    let mut cell: Option<Cell> = None;
    let mut in_value = false;
    let mut in_formula = false;
    let mut in_inline_text = false;
    let mut phonetic_depth = 0usize;
    loop {
        match reader.read_event().map_err(|error| error.to_string())? {
            Event::Start(tag) if tag.local_name().as_ref() == b"row" => {
                position.start_row(&tag)?;
            }
            Event::Empty(tag) if tag.local_name().as_ref() == b"row" => {
                position.start_row(&tag)?;
                position.end_row();
            }
            Event::End(tag) if tag.local_name().as_ref() == b"row" => position.end_row(),
            Event::Start(tag) if tag.local_name().as_ref() == b"c" => {
                let (address, _) = position.cell_attributes(&tag)?;
                cell = Some(Cell {
                    address,
                    kind: attributes(&tag)?.remove("t").unwrap_or_default(),
                    ..Cell::default()
                });
            }
            Event::Empty(tag) if tag.local_name().as_ref() == b"c" => {
                position.cell_attributes(&tag)?;
            }
            Event::Start(tag) if tag.local_name().as_ref() == b"f" => {
                in_formula = true;
                if let Some(cell) = &mut cell {
                    cell.formula = true;
                }
            }
            Event::Empty(tag) if tag.local_name().as_ref() == b"f" => {
                if let Some(cell) = &mut cell {
                    cell.formula = true;
                }
            }
            Event::End(tag) if tag.local_name().as_ref() == b"f" => in_formula = false,
            Event::Start(tag) if tag.local_name().as_ref() == b"v" => {
                in_value = true;
                if let Some(cell) = &mut cell {
                    cell.has_value = true;
                }
            }
            Event::Empty(tag) if tag.local_name().as_ref() == b"v" => {
                if let Some(cell) = &mut cell {
                    cell.has_value = true;
                }
            }
            Event::Start(tag) if tag.local_name().as_ref() == b"rPh" => phonetic_depth += 1,
            Event::End(tag) if tag.local_name().as_ref() == b"rPh" => {
                phonetic_depth = phonetic_depth.saturating_sub(1)
            }
            Event::Start(tag) | Event::Empty(tag) if tag.local_name().as_ref() == b"is" => {
                if let Some(cell) = &mut cell {
                    cell.has_value = true;
                }
            }
            Event::Start(tag) if tag.local_name().as_ref() == b"t" => {
                in_inline_text = phonetic_depth == 0
                    && cell.as_ref().is_some_and(|cell| cell.kind == "inlineStr");
            }
            Event::End(tag) if tag.local_name().as_ref() == b"t" => in_inline_text = false,
            event @ (Event::Text(_) | Event::GeneralRef(_))
                if in_value || in_formula || in_inline_text =>
            {
                if let Some(cell) = &mut cell {
                    let text =
                        crate::ooxml::event_text(&event).map_err(|error| error.to_string())?;
                    if in_value || in_inline_text {
                        cell.value.push_str(&text);
                    } else {
                        cell.formula_text.push_str(&text);
                    }
                }
            }
            Event::End(tag) if tag.local_name().as_ref() == b"v" => in_value = false,
            Event::End(tag) if tag.local_name().as_ref() == b"c" => {
                if let Some(cell) = cell.take() {
                    let key = (sheet.to_string(), cell.address);
                    if cell.formula {
                        result.formula_cells.insert(key.clone());
                        if !cell.formula_text.is_empty() {
                            result
                                .sheet_formulas
                                .entry(sheet.to_string())
                                .or_default()
                                .push((key.1.clone(), cell.formula_text));
                        }
                        if cell.kind == "str" && cell.has_value && cell.value.is_empty() {
                            result.empty_string_caches += 1;
                        } else if !cell.has_value || cell.value.is_empty() {
                            result.missing_caches.insert(key.clone());
                        }
                        if !result.missing_caches.contains(&key) {
                            result.formula_caches.insert(
                                key.clone(),
                                FormulaCache {
                                    kind: if cell.kind.is_empty() {
                                        "n".into()
                                    } else {
                                        cell.kind.clone()
                                    },
                                    value: cell.value.clone(),
                                },
                            );
                        }
                    }
                    if !cell.formula && cell.has_value {
                        result.scalar_cells.insert(
                            key.clone(),
                            FormulaCache {
                                kind: match cell.kind.as_str() {
                                    "" => "n".into(),
                                    "inlineStr" => "str".into(),
                                    _ => cell.kind.clone(),
                                },
                                value: cell.value.clone(),
                            },
                        );
                    }
                    if cell.kind == "e" {
                        result.errors.insert(key, cell.value);
                    }
                }
                in_value = false;
                in_formula = false;
                in_inline_text = false;
                phonetic_depth = 0;
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A workbook written with dot-relative relationship targets. Valid
    /// OOXML; the importer and surgery resolve it.
    pub(crate) fn dot_relative_workbook(dir: &Path) -> std::path::PathBuf {
        let path = dir.join("dot-relative.xlsx");
        let mut workbook = rust_xlsxwriter::Workbook::new();
        workbook
            .add_worksheet()
            .set_name("Model")
            .unwrap()
            .write_formula(0, 0, "=1+2")
            .unwrap();
        workbook.save(&path).unwrap();
        let rels = {
            let mut archive = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
            zip_text(&mut archive, "xl/_rels/workbook.xml.rels").unwrap()
        };
        let dotted = rels.replace(
            "Target=\"worksheets/sheet1.xml\"",
            "Target=\"./worksheets/sheet1.xml\"",
        );
        assert_ne!(dotted, rels);
        crate::ooxml::rewrite_zip_with_replacements(
            &path,
            &path,
            BTreeMap::from([("xl/_rels/workbook.xml.rels".into(), dotted.into_bytes())]),
        )
        .unwrap();
        path
    }

    #[test]
    fn resolves_dot_relative_workbook_targets_like_the_importer() {
        let dir = tempfile::tempdir().unwrap();
        let integrity = inspect_workbook_integrity(&dot_relative_workbook(dir.path())).unwrap();
        assert_eq!(integrity.summary()["formulaCount"], 1);
    }

    #[test]
    fn baseline_reports_scalar_type_value_and_removal_changes() {
        let mut before = WorkbookPackageIntegrity::default();
        let mut after = WorkbookPackageIntegrity::default();
        scan_sheet(r#"<worksheet><sheetData><row><c r="A1" t="inlineStr"><is><r><t>00</t></r><r><t>123</t></r></is></c><c r="B1" t="b"><v>1</v></c></row></sheetData></worksheet>"#, "Model", &mut before).unwrap();
        scan_sheet(r#"<worksheet><sheetData><row><c r="A1"><v>123</v></c><c r="C1" t="inlineStr"><is><t>new</t></is></c></row></sheetData></worksheet>"#, "Model", &mut after).unwrap();
        let comparison = after.compare(&before);
        assert_eq!(comparison["ok"], true); // Intent requires caller review.
        assert_eq!(comparison["reviewRequired"], true);
        assert_eq!(comparison["changedScalarCount"], 2);
        assert_eq!(comparison["changedScalarTypeCount"], 1);
        assert_eq!(comparison["removedScalarCount"], 1);
        assert_eq!(comparison["addedScalarCount"], 1);
        assert_eq!(comparison["changedScalars"][0]["before"]["value"], "00123");
        assert_eq!(comparison["changedScalars"][0]["after"]["type"], "n");
        assert_eq!(before.compare(&before)["reviewRequired"], false);
    }

    #[test]
    fn scalar_comparison_detects_cents_on_large_inputs_without_flagging_numeric_spelling() {
        let mut before = WorkbookPackageIntegrity::default();
        let mut after = WorkbookPackageIntegrity::default();
        scan_sheet(r#"<worksheet><sheetData><row><c r="A1"><v>1000000000000</v></c><c r="B1"><v>1.0</v></c></row></sheetData></worksheet>"#, "Model", &mut before).unwrap();
        scan_sheet(r#"<worksheet><sheetData><row><c r="A1"><v>1000000000000.01</v></c><c r="B1"><v>1e0</v></c></row></sheetData></worksheet>"#, "Model", &mut after).unwrap();
        let comparison = after.compare(&before);
        assert_eq!(comparison["reviewRequired"], true);
        assert_eq!(comparison["changedScalarCount"], 1);
        assert_eq!(comparison["changedScalars"][0]["cell"], "A1");
    }

    #[test]
    fn distinguishes_missing_cache_from_typed_empty_string_and_counts_shared_followers() {
        let mut result = WorkbookPackageIntegrity::default();
        scan_sheet(r#"<worksheet><sheetData><row r="1"><c r="A1"/><c r="B1" t="str"><f>IF(1,"",2)</f><v/></c><c r="C1"><f>SUM(1,2)</f><v/></c><c r="D1"><f t="shared" si="0"/><v>3</v></c><c r="E1" t="e"><f>1/0</f><v>#DIV/0!</v></c><c r="F1"><f>1+2</f></c></row></sheetData></worksheet>"#, "Model", &mut result).unwrap();
        assert_eq!(result.formula_cells.len(), 5);
        assert_eq!(result.empty_string_caches, 1);
        assert_eq!(result.missing_caches.len(), 2);
        assert!(result
            .missing_caches
            .contains(&("Model".into(), "C1".into())));
        assert_eq!(result.errors.len(), 1);
    }

    #[test]
    fn plain_feature_names_count_what_a_reader_sees() {
        let parts = [
            "xl/charts/chart1.xml",
            "xl/charts/chartEx1.xml",
            "xl/charts/chart2.xml",
            "xl/charts/style1.xml",
            "xl/charts/_rels/chart1.xml.rels",
            "xl/pivotTables/pivotTable1.xml",
            "xl/pivotCache/pivotCacheDefinition1.xml",
            "xl/media/image1.png",
            "xl/drawings/drawing1.xml",
            "xl/vbaProject.bin",
        ]
        .map(String::from);
        assert_eq!(
            plain_feature_names(&parts),
            [
                "3 charts",
                "1 pivot table",
                "1 image",
                "shapes and drawings",
                "macros (VBA)"
            ]
        );
        let cache_only = ["xl/pivotCache/pivotCacheRecords1.xml".to_string()];
        assert_eq!(plain_feature_names(&cache_only), ["pivot table data"]);
        assert!(plain_feature_names(&[]).is_empty());
    }

    /// Derived from the family tables: every family gets its own plain
    /// name, never the "other" count, so a consent prompt names what it can.
    #[test]
    fn every_feature_part_family_has_a_plain_name() {
        let named = NAMED_PART_FAMILIES
            .iter()
            .flat_map(|(prefixes, _)| *prefixes);
        for prefix in FEATURE_PART_PREFIXES.iter().chain(named) {
            for file in ["x.xml", "_rels/x.xml.rels"] {
                let part = format!("{prefix}{file}");
                assert!(is_preserved_feature_part(&part));
                let names = plain_feature_names(std::slice::from_ref(&part));
                assert_eq!(names.len(), 1, "{part}: {names:?}");
                assert!(!names[0].contains("other workbook part"), "{part}");
            }
        }
        assert!(is_preserved_feature_part(MACRO_PROJECT_PART));
        assert_eq!(
            plain_feature_names(&[MACRO_PROJECT_PART.to_string()]),
            ["macros (VBA)"]
        );
    }

    /// The classifier is "everything but structure", so a part family this
    /// module has never heard of is still the user's and still gets a name.
    #[test]
    fn unknown_parts_are_features_and_structure_is_not() {
        for part in STRUCTURAL_PARTS {
            assert!(!is_preserved_feature_part(part), "{part}");
        }
        for part in [
            "xl/worksheets/sheet1.xml",
            "xl/worksheets/_rels/sheet1.xml.rels",
            "xl/theme/theme1.xml",
            "xl/printerSettings/printerSettings1.bin",
            "docProps/thumbnail.jpeg",
            "xl/charts/",
        ] {
            assert!(!is_preserved_feature_part(part), "{part}");
        }
        let unknown =
            ["xl/futureFeature/part1.xml", "xl/richData/rdrichvalue.xml"].map(String::from);
        for part in &unknown {
            assert!(is_preserved_feature_part(part), "{part}");
        }
        assert_eq!(plain_feature_names(&unknown), ["2 other workbook parts"]);
        assert_eq!(
            plain_feature_names(&unknown[..1]),
            ["1 other workbook part"]
        );
    }

    #[test]
    fn baseline_flags_lost_caches_extended_charts_and_new_errors() {
        let mut baseline = WorkbookPackageIntegrity::default();
        scan_sheet(r#"<worksheet><c r="A1"><f>1+2</f><v>3</v></c><c r="B1" t="e"><f>1/0</f><v>#DIV/0!</v></c></worksheet>"#, "Model", &mut baseline).unwrap();
        baseline
            .preserved_parts
            .insert("xl/charts/chartEx1.xml".into());
        let mut after = WorkbookPackageIntegrity::default();
        scan_sheet(r#"<worksheet><c r="A1"><f>1+2</f><v/></c><c r="B1" t="e"><f>1/0</f><v>#DIV/0!</v></c><c r="C1" t="e"><f>missing()</f><v>#NAME?</v></c></worksheet>"#, "Model", &mut after).unwrap();
        let report = after.compare(&baseline);
        assert_eq!(report["ok"], false);
        assert_eq!(report["lostFormulaCacheCount"], 1);
        assert_eq!(report["newCachedErrorCount"], 1);
        assert_eq!(report["droppedPartCount"], 1);
        assert_eq!(baseline.compare(&baseline)["ok"], true);
    }

    #[test]
    fn baseline_detects_changed_cache_types_and_values_without_new_errors() {
        let mut before = WorkbookPackageIntegrity::default();
        scan_sheet(r#"<worksheet><c r="A1"><f>IF(ISNUMBER(B1),B1,"Unavailable")</f><v>0.025</v></c><c r="A2"><f t="shared" si="0"/><v>12</v></c></worksheet>"#, "Model", &mut before).unwrap();
        let mut after = WorkbookPackageIntegrity::default();
        scan_sheet(r#"<worksheet><c r="A1" t="str"><f>IF(ISNUMBER(B1), B1, "Unavailable")</f><v>Unavailable</v></c><c r="A2"><f t="shared" si="0"/><v>12000</v></c></worksheet>"#, "Model", &mut after).unwrap();
        let report = after.compare(&before);
        assert_eq!(report["ok"], false, "a number that became text fails");
        assert_eq!(report["reviewRequired"], true);
        assert_eq!(report["newCachedErrorCount"], 0);
        assert_eq!(report["changedFormulaCacheCount"], 2);
        assert_eq!(report["changedFormulaCacheTypeCount"], 1);
        assert_eq!(report["changedToTextFormulaCacheCount"], 1);
        assert_eq!(report["changedFormulaCaches"][0]["before"]["type"], "n");
        assert_eq!(report["changedFormulaCaches"][0]["after"]["type"], "str");
        // The same-type recalculation alone is review evidence, not damage.
        let a1 = after
            .formula_caches
            .get_mut(&("Model".into(), "A1".into()))
            .unwrap();
        a1.kind = "n".into();
        a1.value = "0.025".into();
        let report = after.compare(&before);
        assert_eq!(report["ok"], true, "{report}");
        assert_eq!(report["reviewRequired"], true);
        assert_eq!(report["changedFormulaCacheCount"], 1);
        assert_eq!(before.compare(&before)["reviewRequired"], false);
    }

    /// A historical update recalculates many dependents, fills blank-guard
    /// and "Unavailable" formulas, and repairs lookups. The one result that
    /// became text sorts after all of them by (sheet, cell), yet it must be
    /// first in the 20-item sample, followed by the other type changes: the
    /// counts alone cannot locate them.
    #[test]
    fn results_that_became_text_fail_and_sample_first_while_fills_and_repairs_pass() {
        let row = |value: usize| -> String {
            (1..=SAMPLE_LIMIT + 5)
                .map(|n| format!(r#"<c r="A{n}"><f>B{n}*2</f><v>{}</v></c>"#, n * value))
                .collect()
        };
        let mut before = WorkbookPackageIntegrity::default();
        scan_sheet(
            &format!("<worksheet>{}</worksheet>", row(1)),
            "Assumptions",
            &mut before,
        )
        .unwrap();
        scan_sheet(r#"<worksheet><c r="C37" t="str"><f>IF(B5="","",B5*2)</f><v></v></c><c r="C38" t="str"><f>IF(ISNUMBER(B6),B6,"Unavailable")</f><v>Unavailable</v></c><c r="C39" t="e"><f>VLOOKUP(A1,T,2,0)</f><v>#N/A</v></c><c r="C40"><f>IF(ISNUMBER(B1),B1,"Unavailable")</f><v>0.025</v></c></worksheet>"#, "Model", &mut before).unwrap();
        let mut after = WorkbookPackageIntegrity::default();
        scan_sheet(
            &format!("<worksheet>{}</worksheet>", row(3)),
            "Assumptions",
            &mut after,
        )
        .unwrap();
        scan_sheet(r#"<worksheet><c r="C37"><f>IF(B5="","",B5*2)</f><v>42</v></c><c r="C38"><f>IF(ISNUMBER(B6),B6,"Unavailable")</f><v>7</v></c><c r="C39"><f>VLOOKUP(A1,T,2,0)</f><v>7</v></c><c r="C40" t="str"><f>IF(ISNUMBER(B1),B1,"Unavailable")</f><v>Unavailable</v></c></worksheet>"#, "Model", &mut after).unwrap();
        let report = after.compare(&before);
        assert_eq!(report["ok"], false, "{report}");
        assert_eq!(report["changedFormulaCacheCount"], SAMPLE_LIMIT + 9);
        assert_eq!(report["changedFormulaCacheTypeCount"], 4);
        assert_eq!(report["changedToTextFormulaCacheCount"], 1);
        let samples = report["changedFormulaCaches"].as_array().unwrap();
        assert_eq!(samples.len(), SAMPLE_LIMIT);
        let cells: Vec<_> = samples[..4].iter().map(|s| s["cell"].clone()).collect();
        assert_eq!(cells, ["C40", "C37", "C38", "C39"], "{report}");
        assert_eq!(samples[0]["after"]["type"], "str");
        // With the number-to-text damage undone, the fills and the repaired
        // lookup are review evidence, not failures.
        let c40 = after
            .formula_caches
            .get_mut(&("Model".into(), "C40".into()))
            .unwrap();
        c40.kind = "n".into();
        c40.value = "0.03".into();
        let report = after.compare(&before);
        assert_eq!(report["ok"], true, "{report}");
        assert_eq!(report["changedFormulaCacheTypeCount"], 3);
        assert_eq!(report["changedToTextFormulaCacheCount"], 0);
        assert_eq!(report["reviewRequired"], true);
    }

    /// `IFERROR(..., "")` over an existing error removes no error cache and
    /// adds none, yet the reader now sees a blank where a failure was.
    #[test]
    fn an_error_hidden_behind_text_fails() {
        let mut before = WorkbookPackageIntegrity::default();
        scan_sheet(r#"<worksheet><c r="E5" t="e"><f>VLOOKUP(A5,T,2,0)</f><v>#N/A</v></c><c r="E6" t="e"><f>B6/C6</f><v>#DIV/0!</v></c></worksheet>"#, "Model", &mut before).unwrap();
        let mut after = WorkbookPackageIntegrity::default();
        scan_sheet(r#"<worksheet><c r="E5" t="str"><f>IFERROR(VLOOKUP(A5,T,2,0),"")</f><v></v></c><c r="E6" t="str"><f>IFERROR(B6/C6,"n/a")</f><v>n/a</v></c></worksheet>"#, "Model", &mut after).unwrap();
        let report = after.compare(&before);
        assert_eq!(report["ok"], false, "{report}");
        assert_eq!(report["newCachedErrorCount"], 0);
        assert_eq!(report["changedToTextFormulaCacheCount"], 2);
    }

    #[test]
    fn cache_comparison_accepts_numeric_serialization_and_roundoff_not_text_changes() {
        let mut before = WorkbookPackageIntegrity::default();
        scan_sheet(r#"<worksheet><c r="A1"><f>1/10</f><v>1E-1</v></c><c r="A2"><f>1000000+1</f><v>1000001</v></c><c r="A3" t="str"><f>"same"</f><v>same</v></c></worksheet>"#, "Model", &mut before).unwrap();
        let mut after = WorkbookPackageIntegrity::default();
        scan_sheet(r#"<worksheet><c r="A1" t="n"><f>1/10</f><v>0.10000000000000002</v></c><c r="A2"><f>1000000+1</f><v>1000001.0000001</v></c><c r="A3" t="str"><f>"same"</f><v>same</v></c></worksheet>"#, "Model", &mut after).unwrap();
        assert_eq!(after.compare(&before)["ok"], true);
        after
            .formula_caches
            .get_mut(&("Model".into(), "A3".into()))
            .unwrap()
            .value = "Same".into();
        let report = after.compare(&before);
        assert_eq!(report["changedFormulaCacheCount"], 1);
        assert_eq!(report["changedFormulaCacheTypeCount"], 0);
        assert_eq!(report["reviewRequired"], true);
        assert_eq!(
            report["ok"], true,
            "a same-type text change is review evidence"
        );
    }

    #[test]
    fn formula_cache_comparison_resolves_shared_strings_across_packages() {
        let dir = tempfile::tempdir().unwrap();
        let path = dot_relative_workbook(dir.path());
        let sheet = r#"<worksheet><sheetData><row r="1"><c r="A1" t="s"><f>"hello"</f><v>0</v></c></row></sheetData></worksheet>"#;
        crate::ooxml::rewrite_zip_with_replacements(
            &path,
            &path,
            BTreeMap::from([
                ("xl/worksheets/sheet1.xml".into(), sheet.as_bytes().to_vec()),
                (
                    "xl/sharedStrings.xml".into(),
                    b"<sst><si><r><t>hel</t></r><r><t>lo</t></r></si></sst>".to_vec(),
                ),
            ]),
        )
        .unwrap();
        let before = inspect_workbook_integrity(&path).unwrap();
        crate::ooxml::rewrite_zip_with_replacements(
            &path,
            &path,
            BTreeMap::from([
                (
                    "xl/worksheets/sheet1.xml".into(),
                    sheet.replace("<v>0</v>", "<v>1</v>").into_bytes(),
                ),
                (
                    "xl/sharedStrings.xml".into(),
                    b"<sst><si><t>other</t></si><si><t>hello</t></si></sst>".to_vec(),
                ),
            ]),
        )
        .unwrap();
        assert_eq!(
            inspect_workbook_integrity(&path).unwrap().compare(&before)["ok"],
            true
        );
    }
}
