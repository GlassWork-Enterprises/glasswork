//! GlassWork provenance manifest wiring for XLSX packages.

use base64::Engine;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use super::package_wiring::{
    append, entries, Wiring, CONTENT_TYPES_PART, PACKAGE_RELATIONSHIPS_PART,
};

type StorageResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const XLSX_MANIFEST_PART: &str = "customXml/glassworkSpreadsheetManifest.xml";
const XLSX_MANIFEST_REL_TYPE: &str =
    "https://glasswork.ai/relationships/spreadsheet-model-manifest";

/// The manifest key holding a [`SourceStructure`].
pub(crate) const SOURCE_STRUCTURE_KEY: &str = "sourceStructure";

/// Where the cells of the package an export was patched from now live, for
/// `artifact_verify`'s comparison with that package: after rows or columns
/// were inserted or deleted, or a sheet renamed, the same cell sits at a
/// new address. Recorded only when a sheet moved, and it describes only the
/// package whose bytes hash to `source_sha256`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceStructure {
    pub source_sha256: String,
    /// Source sheets whose name, rows or columns changed. A source sheet
    /// not listed kept its name and every address; a deleted one is absent.
    pub sheets: Vec<MovedSourceSheet>,
}

/// One source sheet's new name and the moves of its rows and columns.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MovedSourceSheet {
    /// The sheet's name in the source package.
    pub source: String,
    /// Its name in the export.
    pub current: String,
    /// `[first, last, offset]`: source rows `first..=last` (1-based) are now
    /// at `row + offset`. A source row in no segment was deleted.
    pub rows: Vec<[i64; 3]>,
    /// The same for columns.
    pub cols: Vec<[i64; 3]>,
}

impl MovedSourceSheet {
    /// The export's address of a source cell, or `None` when an edit
    /// deleted its row or column.
    pub fn forward(&self, cell: &str) -> Option<String> {
        let forward = |segments: &[[i64; 3]], index: i64| {
            segments
                .iter()
                .find(|[first, last, _]| (*first..=*last).contains(&index))
                .map(|[_, _, offset]| index + offset)
        };
        let (col, row) = super::a1::parse_cell_ref(cell)?;
        // The record comes from a file: an offset that leaves the sheet
        // names no cell rather than a panic.
        let col = usize::try_from(forward(&self.cols, col as i64)?).ok()?;
        let row = forward(&self.rows, row as i64).filter(|row| *row > 0)?;
        (col > 0).then(|| format!("{}{row}", super::a1::column_label_one_based(col)))
    }
}

/// SHA-256 of a file's bytes, lowercase hex: the identity a
/// [`SourceStructure`] names its source package by.
pub(crate) fn file_sha256(path: &Path) -> std::io::Result<String> {
    use sha2::Digest;
    Ok(format!("{:x}", sha2::Sha256::digest(fs::read(path)?)))
}

/// The part `embed_xlsx_manifest` adds for `manifest`, for a caller that
/// needs its size before embedding it (`embed_manifest_part`).
pub(crate) fn manifest_part(manifest: &Value) -> StorageResult<String> {
    manifest_xml(manifest)
}

pub fn embed_xlsx_manifest(path: &Path, manifest: &Value) -> StorageResult<()> {
    embed_manifest_part(path, manifest_xml(manifest)?)
}

pub(crate) fn embed_manifest_part(path: &Path, manifest_xml: String) -> StorageResult<()> {
    // Read the two wiring parts first, then hand the whole rewrite to the
    // ooxml module — it preserves every other part byte-for-byte and swaps
    // atomically, which is what keeps user workbooks safe here.
    let (content_types, package_rels) = {
        let input = fs::File::open(path)?;
        let mut archive = zip::ZipArchive::new(input)?;
        let mut wiring_part = |name: &str| -> StorageResult<String> {
            Ok(crate::ooxml::zip_text_optional(&mut archive, name)?
                .ok_or_else(|| format!("the package has no {name}"))?)
        };
        (
            wiring_part(CONTENT_TYPES_PART)?,
            wiring_part(PACKAGE_RELATIONSHIPS_PART)?,
        )
    };
    let mut replacements = BTreeMap::new();
    replacements.insert(
        CONTENT_TYPES_PART.to_string(),
        ensure_manifest_content_type(&content_types)?.into_bytes(),
    );
    replacements.insert(
        PACKAGE_RELATIONSHIPS_PART.to_string(),
        ensure_manifest_relationship(&package_rels)?.into_bytes(),
    );
    replacements.insert(XLSX_MANIFEST_PART.to_string(), manifest_xml.into_bytes());
    crate::ooxml::rewrite_zip_with_replacements(path, path, replacements)?;
    Ok(())
}

/// Refuse a staged export another reader could not open, or whose manifest
/// is not registered exactly once (see
/// [`super::package_wiring::verify_workbook_package`]). Run on the staging
/// file after the manifest is embedded and before it replaces the target.
pub(crate) fn verify_exported_package(path: &Path) -> Result<(), String> {
    super::package_wiring::verify_workbook_package(
        path,
        Some((XLSX_MANIFEST_PART, XLSX_MANIFEST_REL_TYPE)),
    )
}

pub fn read_xlsx_manifest(path: &Path) -> StorageResult<Option<Value>> {
    let mut archive = super::package_budget::open_package(
        path,
        &super::operation::SpreadsheetOperationContext::default(),
    )?;
    match crate::ooxml::zip_text_optional(&mut archive, XLSX_MANIFEST_PART)? {
        Some(xml) => Ok(Some(parse_manifest_xml(&xml)?)),
        None => Ok(None),
    }
}

fn manifest_xml(manifest: &Value) -> StorageResult<String> {
    let manifest_json = serde_json::to_vec(manifest)?;
    let encoded = base64::engine::general_purpose::STANDARD.encode(manifest_json);
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><glassworkSpreadsheetManifest xmlns="https://glasswork.ai/spreadsheet-model/manifest/1"><json encoding="base64">{encoded}</json></glassworkSpreadsheetManifest>"#
    ))
}

fn parse_manifest_xml(xml: &str) -> StorageResult<Value> {
    let encoded = xml
        .split("<json encoding=\"base64\">")
        .nth(1)
        .and_then(|tail| tail.split("</json>").next())
        .ok_or("GlassWork spreadsheet manifest JSON payload is missing")?
        .trim();
    let decoded = base64::engine::general_purpose::STANDARD.decode(encoded)?;
    Ok(serde_json::from_slice(&decoded)?)
}

/// `[Content_Types].xml` with the manifest's `<Override>`, added to the
/// entries it already holds. The part is never replaced: one that is not a
/// content-types part is an error.
fn ensure_manifest_content_type(xml: &str) -> Result<String, String> {
    let registered = entries(xml, Wiring::ContentTypes)
        .map_err(|error| format!("{CONTENT_TYPES_PART}: {error}"))?
        .iter()
        .any(|entry| entry.overrides(XLSX_MANIFEST_PART));
    if registered {
        return Ok(xml.to_string());
    }
    append(
        xml,
        Wiring::ContentTypes,
        &format!(r#"<Override PartName="/{XLSX_MANIFEST_PART}" ContentType="application/xml"/>"#),
    )
}

/// `_rels/.rels` with the manifest's `<Relationship>`, added to the
/// relationships it already holds, the one to the workbook among them.
fn ensure_manifest_relationship(xml: &str) -> Result<String, String> {
    let relationships = entries(xml, Wiring::Relationships)
        .map_err(|error| format!("{PACKAGE_RELATIONSHIPS_PART}: {error}"))?;
    let targets_manifest = |target: &str| target.trim_start_matches('/') == XLSX_MANIFEST_PART;
    if relationships.iter().any(|entry| {
        entry.attr("Type") == Some(XLSX_MANIFEST_REL_TYPE)
            || entry.attr("Target").is_some_and(targets_manifest)
    }) {
        return Ok(xml.to_string());
    }
    // An id no other relationship of the part uses.
    let taken = |id: &str| {
        relationships
            .iter()
            .any(|entry| entry.attr("Id") == Some(id))
    };
    let id = std::iter::once("rIdGlassWorkSpreadsheetManifest".to_string())
        .chain((2..).map(|n| format!("rIdGlassWorkSpreadsheetManifest{n}")))
        .find(|id| !taken(id))
        .expect("an unused relationship id exists");
    append(
        xml,
        Wiring::Relationships,
        &format!(
            r#"<Relationship Id="{id}" Type="{XLSX_MANIFEST_REL_TYPE}" Target="{XLSX_MANIFEST_PART}"/>"#
        ),
    )
}
