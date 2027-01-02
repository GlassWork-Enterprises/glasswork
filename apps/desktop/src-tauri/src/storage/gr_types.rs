use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrSource {
    pub id: String,
    pub project_id: String,
    pub source_type: String,
    pub title: String,
    pub locator: String,
    pub content: String,
    pub summary: String,
    pub status: String,
    #[serde(default)]
    pub metadata: Option<GrSourceMetadata>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrSourceMetadata {
    pub source_id: String,
    pub project_id: String,
    pub content_hash: String,
    pub locator_canonical: String,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub external_item_id: Option<String>,
    #[serde(default)]
    pub mime_type: Option<String>,
    #[serde(default)]
    pub byte_size: Option<i64>,
    #[serde(default)]
    pub modified_at: Option<String>,
    /// Where this source's bytes were materialized inside the project's
    /// sources directory. For local uploads and pasted text this equals the
    /// locator; web sources keep their URL as locator and record their
    /// snapshot file here. None for reference-only sources (folder items,
    /// legacy rows).
    #[serde(default)]
    pub materialized_path: Option<String>,
    pub imported_at: DateTime<Utc>,
    pub extraction_backend: String,
    pub extraction_quality: serde_json::Value,
    pub source_policy_snapshot: serde_json::Value,
    pub static_snapshot: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrChunk {
    pub id: String,
    pub project_id: String,
    pub source_id: String,
    pub chunk_index: i64,
    pub title: String,
    pub locator: String,
    pub content: String,
    #[serde(default)]
    pub bbox: Option<[f32; 4]>,
    #[serde(default)]
    pub parent_chunk_id: Option<String>,
    #[serde(default = "default_atomic_chunk_kind")]
    pub chunk_kind: String,
    #[serde(default)]
    pub token_count: i64,
    #[serde(default)]
    pub char_start: Option<i64>,
    #[serde(default)]
    pub char_end: Option<i64>,
    #[serde(default = "empty_json_object")]
    pub anchor: serde_json::Value,
    #[serde(default)]
    pub heading_path: Vec<String>,
    #[serde(default)]
    pub source_version_hash: Option<String>,
    #[serde(default)]
    pub extraction_confidence: Option<f32>,
    pub token_terms: Vec<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

fn default_atomic_chunk_kind() -> String {
    "atomic".to_string()
}

fn empty_json_object() -> serde_json::Value {
    serde_json::json!({})
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrRetrievalFilters {
    pub selected_source_ids: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrSubquery {
    pub id: String,
    pub query: String,
    pub purpose: String,
    pub weight: f32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrQueryPlan {
    pub original_query: String,
    pub intent: String,
    pub subqueries: Vec<GrSubquery>,
    pub filters: GrRetrievalFilters,
    pub requires_contradiction_search: bool,
    pub requires_table_extraction: bool,
    pub context_budget_tokens: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrRetrievalCandidate {
    pub chunk_id: String,
    pub source_id: String,
    pub retriever: String,
    pub subquery_id: String,
    pub raw_score: f32,
    pub normalized_score: f32,
    pub rank: usize,
    pub matched_terms: Vec<String>,
    pub reason: String,
}

/// One retained Markdown-table column. Context applies only inside this table,
/// never to another column or source passage. Values remain literal declarations.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrTableColumnMetadata {
    pub header_line: usize,
    pub last_line: usize,
    pub column: usize,
    pub header: String,
    pub reporting_period: GrMetadataStamp,
    pub units: GrMetadataStamp,
}

/// Qualified document-header declarations. Line numbers refer to the stored
/// source text, not to the cited passage. Periods are report context, never a
/// replacement for a table column's comparison period; units are not inherited.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrSourceHeaderMetadata {
    pub source_version_hash: String,
    pub publication_date: GrMetadataStamp,
    pub reporting_period: GrMetadataStamp,
}

/// Literal declarations captured from this passage, not inferred source-wide facts.
/// A declaration's line is retained so consumers can assess its scope. Missing
/// declarations never fall back to capture, import, or filesystem timestamps.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrMetadataStamp {
    pub status: GrMetadataStatus,
    pub declarations: Vec<GrMetadataDeclaration>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrMetadataStatus {
    #[default]
    Unknown,
    Declared,
    Conflicting,
    Ambiguous,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrMetadataDeclaration {
    pub value: String,
    /// One-based line within the immutable cited passage.
    pub line: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrPassageMetadata {
    #[serde(default)]
    pub table_scope_note: Option<String>,
    #[serde(default)]
    pub source_header: Option<GrSourceHeaderMetadata>,
    #[serde(default)]
    pub table_columns: Vec<GrTableColumnMetadata>,
    /// SHA-256 of the original cited passage, excluding stitched neighbours.
    #[serde(default)]
    pub passage_content_hash: Option<String>,
    pub publication_date: GrMetadataStamp,
    pub reporting_period: GrMetadataStamp,
    pub units: GrMetadataStamp,
    pub source_version_hash: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationCitation {
    #[serde(default)]
    pub passage_metadata: GrPassageMetadata,
    pub id: String,
    pub source_id: String,
    pub source_title: String,
    pub location: String,
    #[serde(default)]
    pub anchor_kind: Option<String>,
    #[serde(default)]
    pub anchor_label: Option<String>,
    #[serde(default)]
    pub page_number: Option<i64>,
    #[serde(default)]
    pub slide_number: Option<i64>,
    #[serde(default)]
    pub timecode_start_seconds: Option<f32>,
    #[serde(default)]
    pub timecode_end_seconds: Option<f32>,
    /// Bounding box of the cited region on the source page, in PDF points:
    /// [x0, y0, x1, y1]. Populated only when the extraction backend provides
    /// spatial data (Tier-0 pdfium / Tier-1 docling); None otherwise.
    /// Append-only: serde-default keeps every stored/older payload valid.
    #[serde(default)]
    pub bbox: Option<[f32; 4]>,
    /// Immutable full chunk captured with the citation. The compact excerpt
    /// is for display; this is the stable coordinate space for claim anchors.
    #[serde(default)]
    pub passage_text: Option<String>,
    pub excerpt: String,
    pub support_strength: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrEvidenceItem {
    pub citation: ConversationCitation,
    pub role: String,
    pub relevance_score: f32,
    pub support_strength: String,
    pub parent_chunk_id: Option<String>,
    pub packed_text: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrEvidenceRejection {
    pub chunk_id: String,
    pub source_id: String,
    pub reason: String,
    pub score: f32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrCoverageAssessment {
    pub candidate_count: usize,
    pub selected_count: usize,
    pub unique_source_count: usize,
    pub has_contradictions: bool,
    pub missing_evidence: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrEvidenceSet {
    pub id: String,
    pub project_id: String,
    pub query: String,
    pub candidates: Vec<GrRetrievalCandidate>,
    pub selected: Vec<GrEvidenceItem>,
    pub rejected: Vec<GrEvidenceRejection>,
    pub coverage: GrCoverageAssessment,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrContradiction {
    pub id: String,
    pub topic: String,
    pub summary: String,
    pub source_a_id: String,
    pub source_a_title: String,
    pub citation_a_id: String,
    pub evidence_a: String,
    pub source_b_id: String,
    pub source_b_title: String,
    pub citation_b_id: String,
    pub evidence_b: String,
    pub confidence: f32,
    pub status: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrClaim {
    pub id: String,
    pub title: String,
    pub text: String,
    pub citation_ids: Vec<String>,
    pub confidence: f32,
    pub missing_evidence: Vec<String>,
    /// Citations whose excerpt aligns with this claim. Populated when
    /// multiple sources support the same claim so the UI can render an
    /// "agree" badge.
    #[serde(default)]
    pub agreeing_citation_ids: Vec<String>,
    /// Citations whose excerpt contradicts this claim. Used for the
    /// side-by-side compare-claims view.
    #[serde(default)]
    pub disagreeing_citation_ids: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrPage {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub body: String,
    pub status: String,
    pub source_ids: Vec<String>,
    pub claim_ids: Vec<String>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrMemoDraft {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub body: String,
    pub artifact_type: String,
    pub citation_ids: Vec<String>,
    pub source_ids: Vec<String>,
    pub metadata: serde_json::Value,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrSourcePolicy {
    pub project_id: String,
    pub web_access: String,
    pub connector_access: String,
    pub allow_local_files: bool,
    pub allow_pasted_text: bool,
    pub allow_web_search: bool,
    pub include_default_trusted: bool,
    pub selected_source_ids: Vec<String>,
    pub allowed_domains: Vec<String>,
    pub blocked_domains: Vec<String>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrSnapshot {
    pub project_id: String,
    pub sources: Vec<GrSource>,
    pub chunks: Vec<GrChunk>,
    pub source_policy: GrSourcePolicy,
    pub citations: Vec<ConversationCitation>,
    pub claims: Vec<GrClaim>,
    pub pages: Vec<GrPage>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrAnalysis {
    pub query: String,
    pub mode: String,
    pub answer: String,
    pub citations: Vec<ConversationCitation>,
    pub claims: Vec<GrClaim>,
    #[serde(default)]
    pub contradictions: Vec<GrContradiction>,
    #[serde(default)]
    pub query_plan: GrQueryPlan,
    #[serde(default)]
    pub evidence_set: GrEvidenceSet,
    pub unsupported: bool,
    /// Set by builds before 2026-10-25 when the configured model was
    /// unavailable and a different one answered, read like
    /// "anthropic/claude-opus-5" (the model the user asked for). Answers now
    /// come only from the run's provider, so nothing sets it; saved analyses
    /// keep saying so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_substituted_for: Option<String>,
    /// The provider/model that actually produced this answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_by: Option<String>,
    /// The check on a model-written answer returned no verdict, so `answer`
    /// holds source passages instead. The answer card says so.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub answer_check_failed: bool,
}
