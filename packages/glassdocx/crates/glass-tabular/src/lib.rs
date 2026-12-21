//! Small, format-neutral table transfer contract.
//!
//! GlassPDF and GlassDocx retain their own parsing and anchor semantics. This
//! module only describes a captured rectangular result so GlassWork can pass
//! it to GlassSheet or an export writer without inventing a third document
//! engine.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TableSourceKind {
    Pdf,
    Docx,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TableAnchor {
    pub source_kind: TableSourceKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_number: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bbox: Option<[f32; 4]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table_ordinal: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TableCellAnchor {
    pub table: TableAnchor,
    pub row_index: usize,
    pub column_index: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paragraph_ids: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TableCell {
    pub row_index: usize,
    pub column_index: usize,
    pub text: String,
    #[serde(default = "one")]
    pub row_span: usize,
    #[serde(default = "one")]
    pub column_span: usize,
    pub anchor: TableCellAnchor,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TableCandidate {
    /// Stable only for the unchanged source revision represented by the
    /// capture request. A new source revision is always recaptured.
    pub id: String,
    pub source_kind: TableSourceKind,
    pub label: String,
    pub anchor: TableAnchor,
    pub row_count: usize,
    pub column_count: usize,
    pub confidence: f32,
    pub extraction_note: String,
    pub preview: Vec<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TableSnapshot {
    pub candidate: TableCandidate,
    pub source_hash: String,
    pub cells: Vec<TableCell>,
    pub diagnostics: Vec<String>,
}

fn one() -> usize {
    1
}
