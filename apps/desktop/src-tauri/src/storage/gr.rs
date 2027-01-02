use crate::document_extract::{ParsedDocument, ParsedDocumentBlock, ParsedDocumentChunk};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

use super::db;
use super::gr_artifacts::research_artifact_body;
use super::gr_chunking::chunk_source;
use super::gr_citations::{chunks_to_citations, chunks_to_citations_limit};
use super::gr_evidence::{build_claims, detect_contradictions};
pub use super::gr_policy::{
    domain_allowed_by_policy, domain_blocked_by_policy, project_web_source_domains,
};
use super::gr_policy::{
    normalize_domain_list, normalize_id_list, source_allowed_by_policy, web_source_domains,
};
use super::gr_text::{
    cosine_similarity, lexical_chunk_score, stable_content_hash, summarize, tokenize,
    tokenize_exact, QueryProfile,
};
#[cfg(test)]
use super::gr_text::{score_terms, select_ranked_chunks};
pub use super::gr_types::*;
const CANDIDATE_POOL_LIMIT: usize = 80;
const BROAD_EVIDENCE_LIMIT: usize = 24;
const DEFAULT_EVIDENCE_LIMIT: usize = 8;
const MIN_SELECTED_NORMALIZED_SCORE: f32 = 0.30;
const STITCH_WORD_CAP: usize = 700;
const STITCH_OVERLAP_WINDOW: usize = 60;
const RRF_K: f32 = 60.0;
const FTS_CANDIDATE_MULTIPLIER: usize = 4;
use super::gr_fts::{is_missing_fts5_error, GR_CHUNKS_FTS_SQL};

#[derive(Debug, Clone)]
struct RankedEvidenceChunk {
    chunk: GrChunk,
    fused_score: f32,
    best_normalized_score: f32,
    best_purpose: String,
    candidate_records: Vec<GrRetrievalCandidate>,
}

#[derive(Debug, Clone)]
struct CandidateAccumulator {
    chunk: GrChunk,
    fused_score: f32,
    best_normalized_score: f32,
    best_purpose: String,
    candidate_records: Vec<GrRetrievalCandidate>,
}

#[derive(Debug, Clone)]
struct GrEvidenceBuild {
    query_plan: GrQueryPlan,
    evidence_set: GrEvidenceSet,
}

#[derive(Debug, Clone)]
struct FtsEvidenceCandidate {
    chunk_id: String,
    subquery_id: String,
    purpose: String,
    weight: f32,
    raw_score: f32,
    normalized_score: f32,
    rank: usize,
}

#[derive(Debug, Clone)]
pub(crate) struct SourceUpsertPlan {
    pub source: GrSource,
    pub content_unchanged: bool,
    expected_source: Option<GrSource>,
}

pub fn save_source(source: &GrSource) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    save_source_record(source)?;
    sync_chunks_for_source(source)?;
    sync_source_blocks_for_plain_source(source)?;
    sync_source_summary(source)?;
    Ok(())
}

/// Commit a parsed source and its derived index together. A matching file
/// hash does not prove that an older extraction layout is current. Preserve
/// cache rows/vectors when semantic projections match; invalidate only on
/// replacement. The prepared source snapshot prevents stale overwrite or
/// resurrection after another writer changes/deletes the source.
pub(crate) fn commit_parsed_source(
    plan: &SourceUpsertPlan,
    parsed: &ParsedDocument,
) -> Result<bool, Box<dyn std::error::Error + Send + Sync>> {
    let source = &plan.source;
    let desired = if source.status != "indexed" || source.content.trim().is_empty() {
        Vec::new()
    } else if parsed.chunks.is_empty() {
        chunk_source(source)
    } else {
        parsed_source_chunks(source, &parsed.chunks)
    };
    let blocks = parsed_source_blocks(source, &parsed.blocks);
    db::with_db(|conn| {
        conn.execute_batch("BEGIN IMMEDIATE TRANSACTION")?;
        let result = (|| {
            let current =
                find_source_by_canonical_locator_conn(conn, &source.project_id, &source.locator)?;
            if serde_json::to_value(&current)? != serde_json::to_value(&plan.expected_source)? {
                return Err(
                    "Source changed during indexing; retry the import. No index was committed."
                        .into(),
                );
            }
            let mut previous = list_chunks_conn(conn, &source.project_id, Some(&source.id))?;
            previous.sort_by_key(|chunk| chunk.chunk_index);
            if previous
                .iter()
                .any(|chunk| chunk.anchor["chunkLayoutVersion"].as_u64().unwrap_or(0) > 2)
            {
                return Err(
                    "Source index uses a newer extraction layout; reopen it with that app version."
                        .into(),
                );
            }
            let refresh = !plan.content_unchanged
                || previous.len() != desired.len()
                || previous
                    .iter()
                    .zip(&desired)
                    .any(|(old, new)| chunk_projection(old) != chunk_projection(new))
                || source_blocks_conn(conn, &source.id)? != blocks;
            save_source_record_conn(conn, source)?;
            if refresh {
                replace_chunk_rows_conn(conn, &source.id, &desired)?;
                replace_document_blocks_conn(conn, source, &blocks)?;
            }
            sync_source_summary_conn(conn, source)?;
            conn.execute_batch("COMMIT")?;
            Ok(refresh)
        })();
        if result.is_err() {
            let _ = conn.execute_batch("ROLLBACK");
        }
        result
    })
}

fn chunk_projection(chunk: &GrChunk) -> serde_json::Value {
    let mut value = serde_json::to_value(chunk).expect("chunk is serializable");
    // Extraction timestamps are bookkeeping, not semantic cache contents.
    value.as_object_mut().unwrap().remove("createdAt");
    value.as_object_mut().unwrap().remove("updatedAt");
    value
}

fn source_blocks_conn(
    conn: &Connection,
    source_id: &str,
) -> Result<Vec<GrDocumentBlockRow>, Box<dyn std::error::Error + Send + Sync>> {
    let mut statement=conn.prepare("SELECT block_index,kind,text,char_start,char_end,anchor_json,heading_path_json,confidence FROM gr_document_blocks WHERE source_id=? ORDER BY block_index")?;
    let rows = statement
        .query_map([source_id], |row| {
            let anchor: String = row.get(5)?;
            let headings: String = row.get(6)?;
            Ok(GrDocumentBlockRow {
                block_index: row.get(0)?,
                kind: row.get(1)?,
                text: row.get(2)?,
                char_start: row.get(3)?,
                char_end: row.get(4)?,
                anchor: serde_json::from_str(&anchor).unwrap_or(serde_json::Value::Null),
                heading_path: serde_json::from_str(&headings).unwrap_or_default(),
                confidence: row.get(7)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn save_source_record(source: &GrSource) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    db::with_db(|conn| save_source_record_conn(conn, source))
}

pub(crate) fn save_source_record_conn(
    conn: &Connection,
    source: &GrSource,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let metadata = normalized_source_metadata(source);
    // Upsert, never `INSERT OR REPLACE`: with `PRAGMA foreign_keys = ON`,
    // REPLACE deletes the existing row first, cascading away gr_chunks,
    // gr_document_blocks, gr_source_summaries, and gr_source_metadata on
    // every status transition or metadata-only re-save.
    conn.execute(
        "INSERT INTO gr_sources (
            id, project_id, source_type, title, locator, content, summary, status, created_at, updated_at
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT(id) DO UPDATE SET
            project_id = excluded.project_id,
            source_type = excluded.source_type,
            title = excluded.title,
            locator = excluded.locator,
            content = excluded.content,
            summary = excluded.summary,
            status = excluded.status,
            created_at = excluded.created_at,
            updated_at = excluded.updated_at",
        rusqlite::params![
            source.id,
            source.project_id,
            source.source_type,
            source.title,
            source.locator,
            source.content,
            source.summary,
            source.status,
            source.created_at.to_rfc3339(),
            source.updated_at.to_rfc3339(),
        ],
    )?;
    conn.execute(
        "INSERT OR REPLACE INTO gr_source_metadata (
            source_id, project_id, content_hash, locator_canonical, provider, external_item_id,
            mime_type, byte_size, modified_at, imported_at, extraction_backend,
            extraction_quality_json, source_policy_snapshot_json, static_snapshot,
            materialized_path
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        rusqlite::params![
            metadata.source_id,
            metadata.project_id,
            metadata.content_hash,
            metadata.locator_canonical,
            metadata.provider,
            metadata.external_item_id,
            metadata.mime_type,
            metadata.byte_size,
            metadata.modified_at,
            metadata.imported_at.to_rfc3339(),
            metadata.extraction_backend,
            serde_json::to_string(&metadata.extraction_quality)?,
            serde_json::to_string(&metadata.source_policy_snapshot)?,
            if metadata.static_snapshot { 1 } else { 0 },
            metadata.materialized_path,
        ],
    )?;
    Ok(())
}

fn normalized_source_metadata(source: &GrSource) -> GrSourceMetadata {
    let content_hash = source_content_hash(source);
    let imported_at = source
        .metadata
        .as_ref()
        .map(|metadata| metadata.imported_at)
        .unwrap_or(source.created_at);
    GrSourceMetadata {
        source_id: source.id.clone(),
        project_id: source.project_id.clone(),
        content_hash,
        locator_canonical: source
            .metadata
            .as_ref()
            .map(|metadata| metadata.locator_canonical.clone())
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| canonical_locator(&source.locator)),
        provider: source
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.provider.clone()),
        external_item_id: source
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.external_item_id.clone()),
        mime_type: source
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.mime_type.clone())
            .or_else(|| mime_type_for_source(source)),
        byte_size: source
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.byte_size)
            .or_else(|| byte_size_for_source(source)),
        modified_at: source
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.modified_at.clone())
            .or_else(|| modified_at_for_source(source)),
        materialized_path: source
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.materialized_path.clone()),
        imported_at,
        extraction_backend: source
            .metadata
            .as_ref()
            .map(|metadata| metadata.extraction_backend.clone())
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| extraction_backend_for_source(source)),
        extraction_quality: source
            .metadata
            .as_ref()
            .map(|metadata| metadata.extraction_quality.clone())
            .unwrap_or_else(|| extraction_quality_for_source(source)),
        source_policy_snapshot: source
            .metadata
            .as_ref()
            .map(|metadata| metadata.source_policy_snapshot.clone())
            .unwrap_or_else(|| json!({ "sourceType": source.source_type })),
        static_snapshot: source
            .metadata
            .as_ref()
            .map(|metadata| metadata.static_snapshot)
            .unwrap_or_else(|| source.source_type == "cloud"),
    }
}

fn source_content_hash(source: &GrSource) -> String {
    source
        .metadata
        .as_ref()
        .map(|metadata| metadata.content_hash.clone())
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| stable_content_hash(&source.content))
}

fn canonical_locator(locator: &str) -> String {
    let trimmed = locator.trim();
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        let mut value = trimmed.trim_end_matches('/').to_string();
        if let Some(index) = value.find('#') {
            value.truncate(index);
        }
        value
    } else {
        trimmed.to_string()
    }
}

/// Return the underlying source locator for a retrieval chunk locator.
///
/// Grounded Research appends human-readable anchors such as
/// `page 2 chunk 7` to the source locator. Those anchors belong on the
/// citation, not in a source URL or file path that the OS will open.
pub(crate) fn citation_source_locator(locator: &str) -> String {
    let mut value = locator.trim();
    value = strip_numbered_locator_suffix(value, "chunk").unwrap_or(value);
    value = strip_numbered_locator_suffix(value, "page")
        .or_else(|| strip_numbered_locator_suffix(value, "slide"))
        .unwrap_or(value);
    value = strip_timecode_locator_suffix(value).unwrap_or(value);
    value.trim().to_string()
}

fn strip_numbered_locator_suffix<'a>(value: &'a str, marker: &str) -> Option<&'a str> {
    let lower = value.to_ascii_lowercase();
    let needle = format!(" {marker} ");
    let index = lower.rfind(&needle)?;
    let suffix = value[index + needle.len()..].trim();
    (!suffix.is_empty() && suffix.chars().all(|ch| ch.is_ascii_digit()))
        .then(|| value[..index].trim_end())
}

fn strip_timecode_locator_suffix(value: &str) -> Option<&str> {
    let lower = value.to_ascii_lowercase();
    let needle = " timecode ";
    let index = lower.rfind(needle)?;
    let anchor = value[index + needle.len()..].trim();
    (!anchor.is_empty()
        && anchor
            .chars()
            .all(|ch| ch.is_ascii_digit() || matches!(ch, ':' | '.' | '-' | '–')))
    .then(|| value[..index].trim_end())
}

fn mime_type_for_source(source: &GrSource) -> Option<String> {
    match source.source_type.to_ascii_lowercase().as_str() {
        "pdf" => Some("application/pdf".to_string()),
        "docx" => Some(
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document".to_string(),
        ),
        "pptx" => Some(
            "application/vnd.openxmlformats-officedocument.presentationml.presentation".to_string(),
        ),
        "xlsx" => {
            Some("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet".to_string())
        }
        "csv" => Some("text/csv".to_string()),
        "text" | "note" => Some("text/plain".to_string()),
        "web" | "url" => Some("text/html".to_string()),
        _ => None,
    }
}

fn byte_size_for_source(source: &GrSource) -> Option<i64> {
    std::fs::metadata(&source.locator)
        .ok()
        .map(|metadata| metadata.len() as i64)
        .or_else(|| (!source.content.is_empty()).then_some(source.content.len() as i64))
}

fn modified_at_for_source(source: &GrSource) -> Option<String> {
    std::fs::metadata(&source.locator)
        .ok()
        .and_then(|metadata| metadata.modified().ok())
        .map(chrono::DateTime::<Utc>::from)
        .map(|value| value.to_rfc3339())
}

fn extraction_backend_for_source(source: &GrSource) -> String {
    extraction_backend_for_source_type(&source.source_type)
}

fn extraction_backend_for_source_type(source_type: &str) -> String {
    match source_type.to_ascii_lowercase().as_str() {
        "web" | "url" => "http_text".to_string(),
        "note" | "text" => "plain_text".to_string(),
        "cloud" => "connector_static_snapshot".to_string(),
        _ => "fallback".to_string(),
    }
}

fn extraction_quality_for_source(source: &GrSource) -> serde_json::Value {
    json!({
        "chars": source.content.chars().count(),
        "estimatedTokens": ((source.content.chars().count() as f32) / 4.0).ceil() as usize,
        "hasText": !source.content.trim().is_empty(),
    })
}

const SOURCE_SELECT: &str = "SELECT
            s.id, s.project_id, s.source_type, s.title, s.locator, s.content, s.summary,
            s.status, s.created_at, s.updated_at,
            m.content_hash, m.locator_canonical, m.provider, m.external_item_id, m.mime_type,
            m.byte_size, m.modified_at, m.imported_at, m.extraction_backend,
            m.extraction_quality_json, m.source_policy_snapshot_json, m.static_snapshot,
            m.materialized_path
         FROM gr_sources s
         LEFT JOIN gr_source_metadata m ON m.source_id = s.id
";

pub fn list_sources(
    project_id: &str,
) -> Result<Vec<GrSource>, Box<dyn std::error::Error + Send + Sync>> {
    db::with_db(|conn| list_sources_conn(conn, project_id))
}

pub(crate) fn list_sources_conn(
    conn: &Connection,
    project_id: &str,
) -> Result<Vec<GrSource>, Box<dyn std::error::Error + Send + Sync>> {
    let mut stmt = conn.prepare(&format!(
        "{SOURCE_SELECT} WHERE s.project_id = ? ORDER BY s.updated_at DESC"
    ))?;

    let rows = stmt.query_map([project_id], source_from_row)?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

pub(crate) fn find_source_by_canonical_locator(
    project_id: &str,
    locator: &str,
) -> Result<Option<GrSource>, Box<dyn std::error::Error + Send + Sync>> {
    db::with_db(|conn| find_source_by_canonical_locator_conn(conn, project_id, locator))
}

pub(crate) fn find_source_by_canonical_locator_conn(
    conn: &Connection,
    project_id: &str,
    locator: &str,
) -> Result<Option<GrSource>, Box<dyn std::error::Error + Send + Sync>> {
    let locator_canonical = canonical_locator(locator);
    conn.query_row(
        &format!("{SOURCE_SELECT} WHERE s.project_id=?1 AND (m.locator_canonical=?2 OR s.locator=?2) ORDER BY s.updated_at DESC LIMIT 1"),
        rusqlite::params![project_id, locator_canonical],
        source_from_row,
    )
    .optional()
    .map_err(Into::into)
}

pub(crate) fn prepare_source_upsert(
    source: GrSource,
) -> Result<SourceUpsertPlan, Box<dyn std::error::Error + Send + Sync>> {
    db::with_db(|conn| prepare_source_upsert_conn(conn, source))
}

pub(crate) fn prepare_source_upsert_conn(
    conn: &Connection,
    mut source: GrSource,
) -> Result<SourceUpsertPlan, Box<dyn std::error::Error + Send + Sync>> {
    let existing =
        find_source_by_canonical_locator_conn(conn, &source.project_id, &source.locator)?;
    let content_unchanged = existing
        .as_ref()
        .map(|existing| {
            existing.status == "indexed"
                && source_content_hash(existing) == source_content_hash(&source)
        })
        .unwrap_or(false);

    if let Some(existing) = existing.as_ref() {
        source.id = existing.id.clone();
        source.created_at = existing.created_at;
        if let Some(metadata) = source.metadata.as_mut() {
            metadata.source_id = existing.id.clone();
            if let Some(existing_metadata) = existing.metadata.as_ref() {
                metadata.imported_at = existing_metadata.imported_at;
                // A re-ingest that produced no new snapshot must not erase
                // the recorded one via the INSERT OR REPLACE.
                if metadata.materialized_path.is_none() {
                    metadata.materialized_path = existing_metadata.materialized_path.clone();
                }
            }
        }
    }

    Ok(SourceUpsertPlan {
        source,
        content_unchanged,
        expected_source: existing,
    })
}

fn source_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<GrSource> {
    let created_at: String = row.get(8)?;
    let updated_at: String = row.get(9)?;
    let metadata_content_hash: Option<String> = row.get(10)?;
    let imported_at: Option<String> = row.get(17)?;
    let extraction_quality_json: Option<String> = row.get(19)?;
    let source_policy_snapshot_json: Option<String> = row.get(20)?;
    Ok(GrSource {
        id: row.get(0)?,
        project_id: row.get(1)?,
        source_type: row.get(2)?,
        title: row.get(3)?,
        locator: row.get(4)?,
        content: row.get(5)?,
        summary: row.get(6)?,
        status: row.get(7)?,
        metadata: metadata_content_hash.map(|content_hash| GrSourceMetadata {
            source_id: row.get(0).unwrap_or_default(),
            project_id: row.get(1).unwrap_or_default(),
            content_hash,
            locator_canonical: row.get(11).unwrap_or_default(),
            provider: row.get(12).ok().flatten(),
            external_item_id: row.get(13).ok().flatten(),
            mime_type: row.get(14).ok().flatten(),
            byte_size: row.get(15).ok().flatten(),
            modified_at: row.get(16).ok().flatten(),
            materialized_path: row.get(22).ok().flatten(),
            imported_at: imported_at
                .as_deref()
                .map(parse_datetime)
                .unwrap_or_else(Utc::now),
            extraction_backend: row
                .get::<_, Option<String>>(18)
                .ok()
                .flatten()
                .unwrap_or_else(|| "unknown".to_string()),
            extraction_quality: extraction_quality_json
                .as_deref()
                .and_then(|value| serde_json::from_str(value).ok())
                .unwrap_or_else(|| json!({})),
            source_policy_snapshot: source_policy_snapshot_json
                .as_deref()
                .and_then(|value| serde_json::from_str(value).ok())
                .unwrap_or_else(|| json!({})),
            static_snapshot: row.get::<_, Option<i64>>(21).ok().flatten().unwrap_or(1) != 0,
        }),
        created_at: parse_datetime(&created_at),
        updated_at: parse_datetime(&updated_at),
    })
}

pub fn delete_source(
    project_id: &str,
    source_id: &str,
) -> Result<bool, Box<dyn std::error::Error + Send + Sync>> {
    let byte_pointers = db::with_db(|conn| {
        // Capture the byte pointers before the rows go away so the
        // materialized file can be cleaned up afterwards.
        let pointers: Option<(String, Option<String>)> = conn
            .query_row(
                "SELECT s.locator, m.materialized_path
                 FROM gr_sources s
                 LEFT JOIN gr_source_metadata m ON m.source_id = s.id
                 WHERE s.project_id = ?1 AND s.id = ?2",
                rusqlite::params![project_id, source_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .ok();
        conn.execute_batch("BEGIN IMMEDIATE TRANSACTION")?;
        let result = (|| -> Result<bool, Box<dyn std::error::Error + Send + Sync>> {
            let deleted = conn.execute(
                "DELETE FROM gr_sources WHERE project_id = ? AND id = ?",
                rusqlite::params![project_id, source_id],
            )?;
            if deleted > 0 {
                delete_fts_chunks_for_source_conn(conn, source_id)?;
                // The jobs that made the source go with it.
                super::gr_ingestion_jobs::delete_for_source_conn(conn, source_id)?;
            }
            Ok(deleted > 0)
        })();
        match result {
            Ok(deleted) => {
                conn.execute_batch("COMMIT")?;
                Ok(deleted.then_some(pointers).flatten())
            }
            Err(error) => {
                let _ = conn.execute_batch("ROLLBACK");
                Err(error)
            }
        }
    })?;
    // Outside the DB lock: filesystem cleanup must not extend it. The
    // helper only removes files inside the project's sources directory, so
    // reference locators (a user's own file, a URL) pass through untouched.
    let deleted = byte_pointers.is_some();
    if let Some((locator, materialized_path)) = byte_pointers {
        super::gr_files::remove_materialized(project_id, &locator);
        if let Some(path) = materialized_path {
            super::gr_files::remove_materialized(project_id, &path);
        }
    }
    Ok(deleted)
}

fn list_chunks(project_id: &str) -> Result<Vec<GrChunk>, Box<dyn std::error::Error + Send + Sync>> {
    db::with_db(|conn| list_chunks_conn(conn, project_id, None))
}
fn list_chunks_conn(
    conn: &Connection,
    project_id: &str,
    source_id: Option<&str>,
) -> Result<Vec<GrChunk>, Box<dyn std::error::Error + Send + Sync>> {
    let mut stmt = conn.prepare(
            "SELECT
                id, project_id, source_id, chunk_index, title, locator, content,
                token_terms_json, created_at, updated_at, bbox_json,
                parent_chunk_id, chunk_kind, token_count, char_start, char_end,
                anchor_json, heading_path_json, source_version_hash, extraction_confidence
             FROM gr_chunks WHERE project_id = ?1 AND (?2 IS NULL OR source_id=?2) ORDER BY updated_at DESC, chunk_index ASC",
        )?;

    let rows = stmt.query_map(rusqlite::params![project_id, source_id], |row| {
        let token_terms_json: String = row.get(7)?;
        let created_at: String = row.get(8)?;
        let updated_at: String = row.get(9)?;
        let bbox_json: Option<String> = row.get(10)?;
        let anchor_json: String = row.get(16)?;
        let heading_path_json: String = row.get(17)?;
        Ok(GrChunk {
            id: row.get(0)?,
            project_id: row.get(1)?,
            source_id: row.get(2)?,
            chunk_index: row.get(3)?,
            title: row.get(4)?,
            locator: row.get(5)?,
            content: row.get(6)?,
            bbox: bbox_json
                .as_deref()
                .and_then(|value| serde_json::from_str(value).ok()),
            parent_chunk_id: row.get(11)?,
            chunk_kind: row.get(12)?,
            token_count: row.get(13)?,
            char_start: row.get(14)?,
            char_end: row.get(15)?,
            anchor: serde_json::from_str(&anchor_json).unwrap_or_else(|_| json!({})),
            heading_path: serde_json::from_str(&heading_path_json).unwrap_or_default(),
            source_version_hash: row.get(18)?,
            extraction_confidence: row.get(19)?,
            token_terms: serde_json::from_str(&token_terms_json).unwrap_or_default(),
            created_at: parse_datetime(&created_at),
            updated_at: parse_datetime(&updated_at),
        })
    })?;

    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

/// Resolve a durable Grounded Research citation id back to its exact chunk.
/// Kept behind storage so citation inspection does not need to understand the
/// `kc_<source>_<ordinal>` encoding or load a whole workspace snapshot.
pub fn find_chunk_for_citation(
    project_id: &str,
    citation_id: &str,
) -> Result<Option<GrChunk>, Box<dyn std::error::Error + Send + Sync>> {
    Ok(list_chunks(project_id)?
        .into_iter()
        .find(|chunk| citation_id_for_chunk(chunk) == citation_id))
}

pub fn list_chunks_missing_embeddings(
    project_id: &str,
    model: &str,
) -> Result<Vec<GrChunk>, Box<dyn std::error::Error + Send + Sync>> {
    let chunks = ensure_project_chunks(project_id)?;
    let embedded_ids = db::with_db(|conn| {
        let mut stmt = conn.prepare(
            "SELECT chunk_id FROM gr_chunk_embeddings WHERE project_id = ? AND model = ?",
        )?;
        let rows = stmt.query_map(rusqlite::params![project_id, model], |row| row.get(0))?;
        Ok(rows.collect::<Result<HashSet<String>, _>>()?)
    })?;

    Ok(chunks
        .into_iter()
        .filter(|chunk| !embedded_ids.contains(&chunk.id))
        .collect())
}

pub fn embedding_status(
    project_id: &str,
    model: &str,
) -> Result<(usize, usize), Box<dyn std::error::Error + Send + Sync>> {
    let total = ensure_project_chunks(project_id)?.len();
    let embedded = db::with_db(|conn| {
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM gr_chunk_embeddings WHERE project_id = ? AND model = ?",
            rusqlite::params![project_id, model],
            |row| row.get(0),
        )?;
        Ok(count.max(0) as usize)
    })?;
    Ok((embedded.min(total), total))
}

/// Models with at least one embedded chunk for the project, best-covered
/// first. Query-time resolution walks this list and uses the first model it
/// can embed the query with, so retrieval self-heals when the cloud chain is
/// unavailable (falls to whatever coverage exists, hash included). Equal
/// coverage prefers semantic models so retained hash vectors cannot mask a
/// completed semantic index after an earlier offline refresh.
pub fn indexed_embedding_models(
    project_id: &str,
) -> Result<Vec<String>, Box<dyn std::error::Error + Send + Sync>> {
    db::with_db(|conn| indexed_embedding_models_conn(conn, project_id))
}

fn indexed_embedding_models_conn(
    conn: &rusqlite::Connection,
    project_id: &str,
) -> Result<Vec<String>, Box<dyn std::error::Error + Send + Sync>> {
    let mut stmt = conn.prepare(
        "SELECT model, COUNT(*) AS embedded FROM gr_chunk_embeddings
         WHERE project_id = ? GROUP BY model
         ORDER BY embedded DESC, (model = ?) ASC, model ASC",
    )?;
    let rows = stmt.query_map(
        rusqlite::params![project_id, super::gr_local_embed::LOCAL_EMBEDDING_MODEL],
        |row| row.get(0),
    )?;
    Ok(rows.collect::<Result<Vec<String>, _>>()?)
}

/// Delete embeddings for every model outside `keep_models`. Callers must only
/// invoke this once the active model reaches 100% coverage; pruning earlier
/// would delete the fallback coverage query-time resolution depends on.
pub fn prune_chunk_embeddings_except(
    project_id: &str,
    keep_models: &[&str],
) -> Result<usize, Box<dyn std::error::Error + Send + Sync>> {
    db::with_db(|conn| {
        let placeholders = keep_models
            .iter()
            .map(|_| "?")
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "DELETE FROM gr_chunk_embeddings WHERE project_id = ? AND model NOT IN ({placeholders})",
        );
        let mut params: Vec<&dyn rusqlite::ToSql> = vec![&project_id];
        for model in keep_models {
            params.push(model);
        }
        Ok(conn.execute(&sql, params.as_slice())?)
    })
}

/// Content hashes for exactly the given chunk ids. Embedding batches call
/// this per save; fetching only the batch's rows keeps the cost proportional
/// to the batch instead of the whole project corpus.
fn chunk_content_hashes_for(
    project_id: &str,
    chunk_ids: &[&str],
) -> Result<HashMap<String, String>, Box<dyn std::error::Error + Send + Sync>> {
    if chunk_ids.is_empty() {
        return Ok(HashMap::new());
    }
    db::with_db(|conn| {
        let placeholders = chunk_ids.iter().map(|_| "?").collect::<Vec<_>>().join(", ");
        let sql = format!(
            "SELECT id, content FROM gr_chunks WHERE project_id = ? AND id IN ({placeholders})"
        );
        let mut params: Vec<&dyn rusqlite::ToSql> = vec![&project_id];
        for chunk_id in chunk_ids {
            params.push(chunk_id);
        }
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params.as_slice(), |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut hashes = HashMap::new();
        for row in rows {
            let (id, content) = row?;
            hashes.insert(id, stable_content_hash(&content));
        }
        Ok(hashes)
    })
}

pub fn save_chunk_embeddings(
    project_id: &str,
    model: &str,
    embeddings: &[(String, Vec<f32>)],
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let now = Utc::now().to_rfc3339();
    let batch_ids: Vec<&str> = embeddings.iter().map(|(id, _)| id.as_str()).collect();
    let chunk_hashes = chunk_content_hashes_for(project_id, &batch_ids)?;
    db::with_db(|conn| {
        for (chunk_id, vector) in embeddings {
            conn.execute(
                "INSERT OR REPLACE INTO gr_chunk_embeddings (
                    chunk_id, project_id, model, vector_json, updated_at, dimensions, content_hash, vector_format
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                rusqlite::params![
                    chunk_id,
                    project_id,
                    model,
                    serde_json::to_string(vector)?,
                    now,
                    vector.len() as i64,
                    chunk_hashes.get(chunk_id).cloned().unwrap_or_default(),
                    "json_f32",
                ],
            )?;
        }
        Ok(())
    })
}

fn load_chunk_embeddings(
    project_id: &str,
    model: &str,
) -> Result<HashMap<String, Vec<f32>>, Box<dyn std::error::Error + Send + Sync>> {
    db::with_db(|conn| {
        let mut stmt = conn.prepare(
            "SELECT chunk_id, vector_json FROM gr_chunk_embeddings WHERE project_id = ? AND model = ?",
        )?;
        let rows = stmt.query_map(rusqlite::params![project_id, model], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut embeddings = HashMap::new();
        for row in rows {
            let (chunk_id, vector_json) = row?;
            if let Ok(vector) = serde_json::from_str::<Vec<f32>>(&vector_json) {
                embeddings.insert(chunk_id, vector);
            }
        }
        Ok(embeddings)
    })
}

fn sync_chunks_for_source(
    source: &GrSource,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if source.status == "indexed" && !source.content.trim().is_empty() {
        rebuild_chunks_for_source(source)
    } else {
        delete_chunks_for_source(&source.id)
    }
}

fn sync_source_blocks_for_plain_source(
    source: &GrSource,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if source.status != "indexed" || source.content.trim().is_empty() {
        return delete_document_blocks_for_source(&source.id);
    }

    let anchor = json!({
        "locator": source.locator,
        "sourceType": source.source_type,
    });
    replace_document_blocks_raw(
        source,
        vec![GrDocumentBlockRow {
            block_index: 0,
            kind: "source".to_string(),
            text: source.content.trim().to_string(),
            char_start: Some(0),
            char_end: Some(source.content.chars().count() as i64),
            anchor,
            heading_path: Vec::new(),
            confidence: None,
        }],
    )
}

fn sync_source_summary(source: &GrSource) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    db::with_db(|conn| sync_source_summary_conn(conn, source))
}
fn sync_source_summary_conn(
    conn: &Connection,
    source: &GrSource,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    conn.execute(
        "DELETE FROM gr_source_summaries WHERE source_id = ? AND summary_kind = 'source'",
        [source.id.as_str()],
    )?;
    if source.status == "indexed" && !source.summary.trim().is_empty() {
        conn.execute(
                "INSERT OR REPLACE INTO gr_source_summaries (
                    id, project_id, source_id, summary_kind, anchor_json, text, token_count, model, created_at
                ) VALUES (?, ?, ?, 'source', '{}', ?, ?, ?, ?)",
                rusqlite::params![
                    format!("ksummary_{}_source", source.id),
                    source.project_id,
                    source.id,
                    source.summary,
                    source.summary.split_whitespace().count() as i64,
                    "local_summarize",
                    Utc::now().to_rfc3339(),
                ],
            )?;
    }
    Ok(())
}

fn delete_chunks_for_source(
    source_id: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    db::with_db(|conn| {
        delete_fts_chunks_for_source_conn(conn, source_id)?;
        conn.execute("DELETE FROM gr_chunks WHERE source_id = ?", [source_id])?;
        Ok(())
    })
}

fn delete_document_blocks_for_source(
    source_id: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    db::with_db(|conn| {
        conn.execute(
            "DELETE FROM gr_document_blocks WHERE source_id = ?",
            [source_id],
        )?;
        Ok(())
    })
}

fn rebuild_chunks_for_source(
    source: &GrSource,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let chunks = chunk_source(source);
    replace_chunks_for_source(&source.id, chunks)
}

fn parsed_source_chunks(source: &GrSource, parsed_chunks: &[ParsedDocumentChunk]) -> Vec<GrChunk> {
    let now = Utc::now();
    let source_version_hash = source_content_hash(source);
    parsed_chunks
        .iter()
        .map(|chunk| GrChunk {
            id: format!("kchunk_{}_{}", source.id, chunk.index),
            project_id: source.project_id.clone(),
            source_id: source.id.clone(),
            chunk_index: chunk.index,
            title: source.title.clone(),
            locator: locator_for_parsed_chunk(&source.locator, chunk),
            content: chunk.text.clone(),
            bbox: chunk.bbox,
            parent_chunk_id: None,
            chunk_kind: "atomic".to_string(),
            token_count: chunk.text.split_whitespace().count() as i64,
            char_start: Some(chunk.start_char as i64),
            char_end: Some(chunk.end_char as i64),
            anchor: chunk.anchor_json.clone(),
            heading_path: chunk.heading_path.clone(),
            source_version_hash: Some(source_version_hash.clone()),
            extraction_confidence: chunk.confidence,
            token_terms: tokenize(&format!("{} {}", source.title, chunk.text)),
            created_at: now,
            updated_at: now,
        })
        .collect::<Vec<_>>()
}

#[derive(Debug, Clone, PartialEq)]
struct GrDocumentBlockRow {
    block_index: i64,
    kind: String,
    text: String,
    char_start: Option<i64>,
    char_end: Option<i64>,
    anchor: serde_json::Value,
    heading_path: Vec<String>,
    confidence: Option<f32>,
}

fn parsed_source_blocks(
    source: &GrSource,
    blocks: &[ParsedDocumentBlock],
) -> Vec<GrDocumentBlockRow> {
    if source.status != "indexed" || source.content.trim().is_empty() {
        return Vec::new();
    }
    if blocks.is_empty() {
        return vec![GrDocumentBlockRow {
            block_index: 0,
            kind: "source".into(),
            text: source.content.trim().into(),
            char_start: Some(0),
            char_end: Some(source.content.chars().count() as i64),
            anchor: json!({"locator":source.locator,"sourceType":source.source_type}),
            heading_path: Vec::new(),
            confidence: None,
        }];
    }
    blocks
        .iter()
        .map(|block| GrDocumentBlockRow {
            block_index: block.block_index,
            kind: block.kind.clone(),
            text: block.text.clone(),
            char_start: Some(block.start_char as i64),
            char_end: Some(block.end_char as i64),
            anchor: block.anchor_json.clone(),
            heading_path: block.heading_path.clone(),
            confidence: block.confidence,
        })
        .collect()
}

fn replace_document_blocks_raw(
    source: &GrSource,
    blocks: Vec<GrDocumentBlockRow>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    db::with_db(|conn| replace_document_blocks_conn(conn, source, &blocks))
}
fn replace_document_blocks_conn(
    conn: &Connection,
    source: &GrSource,
    blocks: &[GrDocumentBlockRow],
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "DELETE FROM gr_document_blocks WHERE source_id = ?",
        [source.id.as_str()],
    )?;
    for block in blocks {
        conn.execute(
            "INSERT OR REPLACE INTO gr_document_blocks (
                    id, project_id, source_id, block_index, kind, text, char_start, char_end,
                    anchor_json, heading_path_json, confidence, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            rusqlite::params![
                format!("kblock_{}_{}", source.id, block.block_index),
                source.project_id,
                source.id,
                block.block_index,
                block.kind,
                block.text,
                block.char_start,
                block.char_end,
                serde_json::to_string(&block.anchor)?,
                serde_json::to_string(&block.heading_path)?,
                block.confidence,
                now,
            ],
        )?;
    }
    Ok(())
}

fn locator_for_parsed_chunk(source_locator: &str, chunk: &ParsedDocumentChunk) -> String {
    if let Some(page_number) = chunk.page_number {
        format!(
            "{source_locator} page {page_number} chunk {}",
            chunk.index + 1
        )
    } else {
        format!("{source_locator} chunk {}", chunk.index + 1)
    }
}

fn replace_chunks_for_source(
    source_id: &str,
    chunks: Vec<GrChunk>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    db::with_db(|conn| replace_chunks_for_source_conn(conn, source_id, &chunks, None))
}

struct ChunkRefreshState {
    id: String,
    project_id: String,
    chunk_index: i64,
    content: String,
    source_version_hash: Option<String>,
    anchor_json: String,
    char_start: Option<i64>,
    char_end: Option<i64>,
}

impl ChunkRefreshState {
    fn matches(&self, chunk: &GrChunk) -> bool {
        self.id == chunk.id
            && self.project_id == chunk.project_id
            && self.chunk_index == chunk.chunk_index
            && self.content == chunk.content
            && self.source_version_hash == chunk.source_version_hash
            && serde_json::from_str::<serde_json::Value>(&self.anchor_json).ok()
                == Some(chunk.anchor.clone())
            && self.char_start == chunk.char_start
            && self.char_end == chunk.char_end
    }
}

/// One transactional writer for initial indexing and guarded legacy refresh.
/// The source record and original materialized bytes are never rewritten.
fn replace_chunks_for_source_conn(
    conn: &Connection,
    source_id: &str,
    chunks: &[GrChunk],
    guard: Option<(&GrSource, &[GrChunk])>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    conn.execute_batch("BEGIN IMMEDIATE TRANSACTION")?;
    let result = (|| -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        if let Some((source, previous)) = guard {
            let current: Option<(String, String, String, String, String, String)> = conn
                .query_row(
                    "SELECT project_id, content, updated_at, source_type, locator, status FROM gr_sources WHERE id = ?",
                    [source_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?)),
                )
                .optional()?;
            if current
                != Some((
                    source.project_id.clone(),
                    source.content.clone(),
                    source.updated_at.to_rfc3339(),
                    source.source_type.clone(),
                    source.locator.clone(),
                    source.status.clone(),
                ))
            {
                return Err("Source changed during derived-index refresh; retry retrieval.".into());
            }
            let metadata_hash: Option<String> = conn
                .query_row(
                    "SELECT content_hash FROM gr_source_metadata WHERE source_id=?",
                    [source_id],
                    |row| row.get(0),
                )
                .optional()?;
            if metadata_hash
                != source
                    .metadata
                    .as_ref()
                    .map(|metadata| metadata.content_hash.clone())
            {
                return Err(
                    "Source version changed during derived-index refresh; retry retrieval.".into(),
                );
            }
            let mut statement=conn.prepare("SELECT id,project_id,chunk_index,content,source_version_hash,anchor_json,char_start,char_end FROM gr_chunks WHERE source_id=?")?;
            let current = statement
                .query_map([source_id], |row| {
                    Ok(ChunkRefreshState {
                        id: row.get(0)?,
                        project_id: row.get(1)?,
                        chunk_index: row.get(2)?,
                        content: row.get(3)?,
                        source_version_hash: row.get(4)?,
                        anchor_json: row.get(5)?,
                        char_start: row.get(6)?,
                        char_end: row.get(7)?,
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;
            let expected = previous
                .iter()
                .map(|chunk| (chunk.id.as_str(), chunk))
                .collect::<HashMap<_, _>>();
            if current.len() != previous.len()
                || current.iter().any(|state| {
                    !expected
                        .get(state.id.as_str())
                        .is_some_and(|chunk| state.matches(chunk))
                })
            {
                return Err("Chunks changed during derived-index refresh; retry retrieval.".into());
            }
        }
        replace_chunk_rows_conn(conn, source_id, chunks)?;
        Ok(())
    })();
    match result {
        Ok(()) => conn.execute_batch("COMMIT")?,
        Err(error) => {
            let _ = conn.execute_batch("ROLLBACK");
            return Err(error);
        }
    }
    Ok(())
}

fn replace_chunk_rows_conn(
    conn: &Connection,
    source_id: &str,
    chunks: &[GrChunk],
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    conn.execute("DELETE FROM gr_chunks WHERE source_id = ?", [source_id])?;
    for chunk in chunks {
        conn.execute(
            "INSERT OR REPLACE INTO gr_chunks (
                        id, project_id, source_id, chunk_index, title, locator, content,
                        token_terms_json, created_at, updated_at, bbox_json,
                        parent_chunk_id, chunk_kind, token_count, char_start, char_end,
                        anchor_json, heading_path_json, source_version_hash, extraction_confidence
                    ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            rusqlite::params![
                chunk.id,
                chunk.project_id,
                chunk.source_id,
                chunk.chunk_index,
                chunk.title,
                chunk.locator,
                chunk.content,
                serde_json::to_string(&chunk.token_terms)?,
                chunk.created_at.to_rfc3339(),
                chunk.updated_at.to_rfc3339(),
                chunk
                    .bbox
                    .map(|bbox| serde_json::to_string(&bbox))
                    .transpose()?,
                chunk.parent_chunk_id,
                chunk.chunk_kind,
                chunk.token_count,
                chunk.char_start,
                chunk.char_end,
                serde_json::to_string(&chunk.anchor)?,
                serde_json::to_string(&chunk.heading_path)?,
                chunk.source_version_hash,
                chunk.extraction_confidence,
            ],
        )?;
    }
    replace_fts_chunks_for_source_conn(conn, source_id, chunks)?;
    Ok(())
}

fn ensure_fts_schema_conn(
    conn: &Connection,
) -> Result<bool, Box<dyn std::error::Error + Send + Sync>> {
    match conn.execute(GR_CHUNKS_FTS_SQL, []) {
        Ok(_) => Ok(true),
        Err(error) if is_missing_fts5_error(&error) => Ok(false),
        Err(error) => Err(Box::new(error)),
    }
}

fn delete_fts_chunks_for_source_conn(
    conn: &Connection,
    source_id: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if !ensure_fts_schema_conn(conn)? {
        return Ok(());
    }
    conn.execute("DELETE FROM gr_chunks_fts WHERE source_id = ?", [source_id])?;
    Ok(())
}

fn replace_fts_chunks_for_source_conn(
    conn: &Connection,
    source_id: &str,
    chunks: &[GrChunk],
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    delete_fts_chunks_for_source_conn(conn, source_id)?;
    insert_fts_chunks_conn(conn, chunks)
}

fn insert_fts_chunks_conn(
    conn: &Connection,
    chunks: &[GrChunk],
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if chunks.is_empty() || !ensure_fts_schema_conn(conn)? {
        return Ok(());
    }
    for chunk in chunks {
        conn.execute(
            "INSERT INTO gr_chunks_fts (
                chunk_id, project_id, source_id, title, locator, content
            ) VALUES (?, ?, ?, ?, ?, ?)",
            rusqlite::params![
                chunk.id,
                chunk.project_id,
                chunk.source_id,
                chunk.title,
                chunk.locator,
                chunk.content,
            ],
        )?;
    }
    if let Some(project_id) = chunks.first().map(|chunk| chunk.project_id.as_str()) {
        mark_fts_index_status_conn(conn, project_id, "ready")?;
    }
    Ok(())
}

fn mark_fts_index_status_conn(
    conn: &Connection,
    project_id: &str,
    status: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "INSERT OR REPLACE INTO gr_indexes (
            id, project_id, index_kind, model, status, created_at, updated_at
        ) VALUES (?, ?, 'fts5_bm25', 'sqlite_fts5', ?, ?, ?)",
        rusqlite::params![
            format!("kidx_{project_id}_fts5_bm25"),
            project_id,
            status,
            now,
            now,
        ],
    )?;
    Ok(())
}

fn ensure_fts_project_backfilled_conn(
    conn: &Connection,
    project_id: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if !ensure_fts_schema_conn(conn)? {
        mark_fts_index_status_conn(conn, project_id, "unavailable")?;
        return Ok(());
    }

    let chunk_count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM gr_chunks WHERE project_id = ?",
        [project_id],
        |row| row.get(0),
    )?;
    if chunk_count == 0 {
        return Ok(());
    }
    let fts_count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM gr_chunks_fts WHERE project_id = ?",
        [project_id],
        |row| row.get(0),
    )?;
    if fts_count > 0 {
        return Ok(());
    }

    conn.execute(
        "INSERT INTO gr_chunks_fts (
            rowid, chunk_id, project_id, source_id, title, locator, content
        )
        SELECT rowid, id, project_id, source_id, title, locator, content
        FROM gr_chunks
        WHERE project_id = ?",
        [project_id],
    )?;
    mark_fts_index_status_conn(conn, project_id, "ready")?;
    Ok(())
}

/// Upgrade only recognized, unchanged manual-note fallback chunks when that
/// project's corpus is read. Parsed documents and ambiguous/stale indexes are
/// left untouched. This is a derived-text layout repair, not original editing.
fn legacy_note_chunk_refresh(source: &GrSource, previous: &[GrChunk]) -> Option<Vec<GrChunk>> {
    if source.source_type != "note" || source.locator != "manual:text" || previous.is_empty() {
        return None;
    }
    let hash = stable_content_hash(&source.content);
    if source_content_hash(source) != hash {
        return None;
    }
    let replacement = chunk_source(source);
    if replacement.len() != previous.len() {
        return None;
    }
    for (fresh, old) in replacement.iter().zip(previous) {
        if old.id != fresh.id
            || old.project_id != source.project_id
            || old.source_id != source.id
            || old.chunk_index != fresh.chunk_index
            || old.char_start.is_some()
            || old.char_end.is_some()
            || old.source_version_hash.as_deref() != Some(hash.as_str())
            || old.anchor != json!({"locator":source.locator})
            || old.content
                != fresh
                    .content
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
        {
            return None;
        }
    }
    Some(replacement)
}

fn ensure_project_chunks(
    project_id: &str,
) -> Result<Vec<GrChunk>, Box<dyn std::error::Error + Send + Sync>> {
    let existing = list_chunks(project_id)?;
    let chunked_source_ids: HashSet<String> = existing
        .iter()
        .map(|chunk| chunk.source_id.clone())
        .collect();
    let mut rebuilt = false;

    for source in list_sources(project_id)?
        .into_iter()
        .filter(|source| source.status == "indexed" && !source.content.trim().is_empty())
    {
        if !chunked_source_ids.contains(&source.id) {
            rebuild_chunks_for_source(&source)?;
            rebuilt = true;
        } else {
            let previous = existing
                .iter()
                .filter(|chunk| chunk.source_id == source.id)
                .cloned()
                .collect::<Vec<_>>();
            if let Some(replacement) = legacy_note_chunk_refresh(&source, &previous) {
                db::with_db(|conn| {
                    replace_chunks_for_source_conn(
                        conn,
                        &source.id,
                        &replacement,
                        Some((&source, &previous)),
                    )
                })?;
                rebuilt = true;
            }
        }
    }

    if rebuilt {
        list_chunks(project_id)
    } else {
        Ok(existing)
    }
}

fn build_evidence_set(
    project_id: &str,
    query: &str,
    mode: &str,
    source_scope: Option<&HashSet<String>>,
    embedding: Option<(&str, &[f32])>,
    limit: usize,
) -> Result<GrEvidenceBuild, Box<dyn std::error::Error + Send + Sync>> {
    let policy = get_source_policy(project_id)?;
    let mut chunks =
        filter_chunks_by_policy(project_id, ensure_project_chunks(project_id)?, &policy)?;
    if let Some(source_scope) = source_scope {
        chunks.retain(|chunk| source_scope.contains(&chunk.source_id));
    }

    let selected_source_ids = source_scope
        .map(|ids| sorted_ids(ids.iter().cloned()))
        .unwrap_or_else(|| policy.selected_source_ids.clone());
    let query_plan = build_query_plan(query, mode, selected_source_ids);
    let embedding_records = if let Some((model, _)) = embedding {
        load_chunk_embeddings(project_id, model).unwrap_or_default()
    } else {
        HashMap::new()
    };
    let allowed_chunk_ids = chunks
        .iter()
        .map(|chunk| chunk.id.clone())
        .collect::<HashSet<_>>();
    let fts_candidates = fts_candidates_for_query_plan(project_id, &query_plan, &allowed_chunk_ids)
        .unwrap_or_default();
    let ranked = rank_evidence_chunks(
        &chunks,
        &query_plan,
        &fts_candidates,
        embedding,
        &embedding_records,
    );
    let broad_chunks = ranked
        .iter()
        .take(BROAD_EVIDENCE_LIMIT)
        .map(|ranked| ranked.chunk.clone())
        .collect::<Vec<_>>();
    let broad_citations = chunks_to_citations_limit(&broad_chunks, query, BROAD_EVIDENCE_LIMIT);
    let broad_contradictions = detect_contradictions(&broad_citations, query);
    let contradiction_citation_ids = if query_plan.requires_contradiction_search {
        broad_contradictions
            .iter()
            .flat_map(|item| [item.citation_a_id.clone(), item.citation_b_id.clone()])
            .collect::<HashSet<_>>()
    } else {
        HashSet::new()
    };
    let selected_chunks = select_evidence_chunks(
        &ranked,
        &contradiction_citation_ids,
        &query_plan,
        limit.max(1),
    );
    let stitched_texts = stitch_adjacent_chunks(&selected_chunks, &chunks);
    let mut citations = chunks_to_citations_limit(&selected_chunks, query, limit.max(1));
    super::gr_metadata::bind_source_headers(&mut citations, &list_sources(project_id)?);
    let selected_citation_ids = citations
        .iter()
        .map(|citation| citation.id.clone())
        .collect::<HashSet<_>>();
    let selected = build_evidence_items(
        &citations,
        &ranked,
        &contradiction_citation_ids,
        &query_plan,
        &stitched_texts,
    );
    let rejected = ranked
        .iter()
        .filter(|ranked| !selected_citation_ids.contains(&citation_id_for_chunk(&ranked.chunk)))
        .take(12)
        .map(|ranked| GrEvidenceRejection {
            chunk_id: ranked.chunk.id.clone(),
            source_id: ranked.chunk.source_id.clone(),
            reason:
                "Lower ranked after relevance, diversity, and contradiction coverage selection."
                    .to_string(),
            score: ranked.fused_score,
        })
        .collect::<Vec<_>>();
    let candidates = ranked
        .iter()
        .flat_map(|ranked| ranked.candidate_records.clone())
        .take(CANDIDATE_POOL_LIMIT)
        .collect::<Vec<_>>();
    let unique_source_count = selected
        .iter()
        .map(|item| item.citation.source_id.as_str())
        .collect::<HashSet<_>>()
        .len();
    let mut missing_evidence = Vec::new();
    if selected.is_empty() {
        missing_evidence.push(
            "No indexed passage matched the query inside the active source policy.".to_string(),
        );
    }
    if query_plan.requires_contradiction_search && broad_contradictions.is_empty() {
        missing_evidence.push("No conflicting or opposing evidence was retrieved.".to_string());
    }
    let evidence_set = GrEvidenceSet {
        id: format!("kes_{}", Uuid::new_v4()),
        project_id: project_id.to_string(),
        query: query.to_string(),
        candidates,
        selected,
        rejected,
        coverage: GrCoverageAssessment {
            candidate_count: ranked.len(),
            selected_count: citations.len(),
            unique_source_count,
            has_contradictions: !broad_contradictions.is_empty(),
            missing_evidence,
        },
    };

    Ok(GrEvidenceBuild {
        query_plan,
        evidence_set,
    })
}

fn build_query_plan(query: &str, mode: &str, selected_source_ids: Vec<String>) -> GrQueryPlan {
    let normalized_query = query.split_whitespace().collect::<Vec<_>>().join(" ");
    let query_lower = normalized_query.to_lowercase();
    let requires_contradiction_search = mode == "deep_research"
        || contains_any(
            &query_lower,
            &[
                "compare",
                "contrast",
                "conflict",
                "contradict",
                "disagree",
                "versus",
                " vs ",
                "allow",
                "allowed",
                "prohibit",
                "required",
                "optional",
            ],
        );
    let requires_table_extraction = contains_any(
        &query_lower,
        &[
            "table",
            "spreadsheet",
            "sheet",
            "range",
            "row",
            "column",
            "csv",
            "xlsx",
        ],
    );
    let intent = if mode == "deep_research" {
        "deep_research"
    } else if requires_contradiction_search {
        "compare_or_contradiction"
    } else if contains_any(&query_lower, &["summarize", "summary", "overview", "brief"]) {
        "synthesis"
    } else if requires_table_extraction {
        "table_lookup"
    } else {
        "direct_lookup"
    };

    let mut subqueries = vec![GrSubquery {
        id: "subq_primary".to_string(),
        query: normalized_query.clone(),
        purpose: "primary".to_string(),
        weight: 1.0,
    }];
    let entity_query = significant_query_terms(&normalized_query).join(" ");
    if !entity_query.is_empty()
        && normalize_for_compare(&entity_query) != normalize_for_compare(&normalized_query)
    {
        subqueries.push(GrSubquery {
            id: "subq_entities".to_string(),
            query: entity_query,
            purpose: "entity".to_string(),
            weight: 0.78,
        });
    }
    if requires_contradiction_search {
        subqueries.push(GrSubquery {
            id: "subq_opposing".to_string(),
            query: format!(
                "{normalized_query} prohibit deny forbid blocked excluded not optional required conflict contradiction"
            ),
            purpose: "opposing".to_string(),
            weight: 0.68,
        });
    }
    if intent == "synthesis" || mode == "generate" {
        subqueries.push(GrSubquery {
            id: "subq_summary".to_string(),
            query: format!("{normalized_query} overview summary key finding definition"),
            purpose: "source_routing".to_string(),
            weight: 0.45,
        });
    }

    GrQueryPlan {
        original_query: normalized_query,
        intent: intent.to_string(),
        subqueries,
        filters: GrRetrievalFilters {
            selected_source_ids,
        },
        requires_contradiction_search,
        requires_table_extraction,
        context_budget_tokens: match mode {
            "deep_research" => 24_000,
            "analyze" | "generate" => 16_000,
            _ => 8_000,
        },
    }
}

fn fts_candidates_for_query_plan(
    project_id: &str,
    query_plan: &GrQueryPlan,
    allowed_chunk_ids: &HashSet<String>,
) -> Result<Vec<FtsEvidenceCandidate>, Box<dyn std::error::Error + Send + Sync>> {
    if allowed_chunk_ids.is_empty() {
        return Ok(Vec::new());
    }

    db::with_db(|conn| {
        ensure_fts_project_backfilled_conn(conn, project_id)?;
        if !ensure_fts_schema_conn(conn)? {
            return Ok(Vec::new());
        }
        fts_candidates_for_query_plan_conn(conn, project_id, query_plan, allowed_chunk_ids)
    })
}

fn fts_candidates_for_query_plan_conn(
    conn: &Connection,
    project_id: &str,
    query_plan: &GrQueryPlan,
    allowed_chunk_ids: &HashSet<String>,
) -> Result<Vec<FtsEvidenceCandidate>, Box<dyn std::error::Error + Send + Sync>> {
    let mut candidates = Vec::new();
    for subquery in &query_plan.subqueries {
        let Some(match_query) = fts_match_query(&subquery.query) else {
            continue;
        };
        let fetch_limit = (CANDIDATE_POOL_LIMIT * FTS_CANDIDATE_MULTIPLIER) as i64;
        let mut stmt = conn.prepare(&format!(
            "SELECT
                chunk_id,
                {} AS rank_score
             FROM gr_chunks_fts
             WHERE gr_chunks_fts MATCH ?1 AND project_id = ?2
             ORDER BY rank_score ASC
             LIMIT ?3",
            super::gr_fts::BM25_RANK_SQL
        ))?;
        let rows = stmt.query_map(
            rusqlite::params![match_query, project_id, fetch_limit],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, f64>(1)?)),
        )?;
        let mut raw = Vec::new();
        for row in rows {
            let (chunk_id, bm25_score) = row?;
            if allowed_chunk_ids.contains(&chunk_id) {
                raw.push((chunk_id, bm25_to_relevance_score(bm25_score)));
            }
            if raw.len() >= CANDIDATE_POOL_LIMIT {
                break;
            }
        }
        let max_score = raw.iter().map(|(_, score)| *score).fold(0.0_f32, f32::max);
        for (rank_index, (chunk_id, raw_score)) in raw.into_iter().enumerate() {
            candidates.push(FtsEvidenceCandidate {
                chunk_id,
                subquery_id: subquery.id.clone(),
                purpose: subquery.purpose.clone(),
                weight: subquery.weight,
                raw_score,
                normalized_score: normalize_score(raw_score, max_score),
                rank: rank_index + 1,
            });
        }
    }
    Ok(candidates)
}

fn fts_match_query(query: &str) -> Option<String> {
    let mut terms = significant_query_terms(query)
        .into_iter()
        .chain(tokenize_exact(query))
        .filter(|term| term.len() > 2)
        .filter(|term| !QUERY_STOPWORDS.contains(&term.as_str()))
        .collect::<Vec<_>>();
    terms.sort();
    terms.dedup();
    terms.truncate(12);
    if terms.is_empty() {
        return None;
    }
    Some(
        terms
            .into_iter()
            .map(|term| format!("{term}*"))
            .collect::<Vec<_>>()
            .join(" OR "),
    )
}

fn bm25_to_relevance_score(score: f64) -> f32 {
    if score.is_sign_negative() {
        (-score) as f32
    } else {
        (1.0 / (1.0 + score.max(0.0))) as f32
    }
}

fn rank_evidence_chunks(
    chunks: &[GrChunk],
    query_plan: &GrQueryPlan,
    fts_candidates: &[FtsEvidenceCandidate],
    embedding: Option<(&str, &[f32])>,
    embedding_records: &HashMap<String, Vec<f32>>,
) -> Vec<RankedEvidenceChunk> {
    let mut accumulators: HashMap<String, CandidateAccumulator> = HashMap::new();
    let chunks_by_id = chunks
        .iter()
        .map(|chunk| (chunk.id.as_str(), chunk))
        .collect::<HashMap<_, _>>();
    let subqueries_by_id = query_plan
        .subqueries
        .iter()
        .map(|subquery| (subquery.id.as_str(), subquery))
        .collect::<HashMap<_, _>>();

    for fts_candidate in fts_candidates {
        let Some(chunk) = chunks_by_id.get(fts_candidate.chunk_id.as_str()).copied() else {
            continue;
        };
        let Some(subquery) = subqueries_by_id
            .get(fts_candidate.subquery_id.as_str())
            .copied()
        else {
            continue;
        };
        let profile = QueryProfile::new(&subquery.query);
        let matched_terms = matched_terms(&profile, chunk);
        let contribution = (fts_candidate.weight / (RRF_K + fts_candidate.rank as f32))
            + (fts_candidate.normalized_score * 0.04 * fts_candidate.weight);
        let candidate = GrRetrievalCandidate {
            chunk_id: chunk.id.clone(),
            source_id: chunk.source_id.clone(),
            retriever: "fts5_bm25".to_string(),
            subquery_id: fts_candidate.subquery_id.clone(),
            raw_score: fts_candidate.raw_score,
            normalized_score: fts_candidate.normalized_score,
            rank: fts_candidate.rank,
            matched_terms,
            reason: format!("{} BM25 match from SQLite FTS5", fts_candidate.purpose),
        };
        merge_candidate(
            &mut accumulators,
            chunk,
            candidate,
            &fts_candidate.purpose,
            contribution,
        );
    }

    for subquery in &query_plan.subqueries {
        let profile = QueryProfile::new(&subquery.query);
        let mut scored = chunks
            .iter()
            .map(|chunk| {
                let score = lexical_chunk_score(&profile, chunk);
                let matched_terms = matched_terms(&profile, chunk);
                (chunk, score, matched_terms)
            })
            .filter(|(_, score, _)| profile.is_empty() || *score > 0.0)
            .collect::<Vec<_>>();
        scored.sort_by(|(left, left_score, _), (right, right_score, _)| {
            right_score
                .partial_cmp(left_score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| left.updated_at.cmp(&right.updated_at).reverse())
        });
        let max_score = scored
            .iter()
            .map(|(_, score, _)| *score)
            .fold(0.0_f32, f32::max);

        for (rank_index, (chunk, raw_score, matched_terms)) in
            scored.into_iter().take(CANDIDATE_POOL_LIMIT).enumerate()
        {
            let normalized_score = normalize_score(raw_score, max_score);
            let rank = rank_index + 1;
            let contribution = (subquery.weight / (RRF_K + rank as f32))
                + (normalized_score * 0.025 * subquery.weight);
            let candidate = GrRetrievalCandidate {
                chunk_id: chunk.id.clone(),
                source_id: chunk.source_id.clone(),
                retriever: "lexical".to_string(),
                subquery_id: subquery.id.clone(),
                raw_score,
                normalized_score,
                rank,
                matched_terms,
                reason: format!("{} lexical match", subquery.purpose),
            };
            merge_candidate(
                &mut accumulators,
                chunk,
                candidate,
                &subquery.purpose,
                contribution,
            );
        }
    }

    if let Some((model, query_embedding)) = embedding {
        if !query_embedding.is_empty() && !embedding_records.is_empty() {
            let profile = QueryProfile::new(&query_plan.original_query);
            let mut scored = chunks
                .iter()
                .filter_map(|chunk| {
                    let score = embedding_records
                        .get(&chunk.id)
                        .map(|vector| cosine_similarity(query_embedding, vector).max(0.0))
                        .unwrap_or(0.0);
                    (score > 0.0).then(|| (chunk, score, matched_terms(&profile, chunk)))
                })
                .collect::<Vec<_>>();
            scored.sort_by(|(left, left_score, _), (right, right_score, _)| {
                right_score
                    .partial_cmp(left_score)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| left.updated_at.cmp(&right.updated_at).reverse())
            });
            let max_score = scored
                .iter()
                .map(|(_, score, _)| *score)
                .fold(0.0_f32, f32::max);
            for (rank_index, (chunk, raw_score, matched_terms)) in
                scored.into_iter().take(CANDIDATE_POOL_LIMIT).enumerate()
            {
                let normalized_score = normalize_score(raw_score, max_score);
                let rank = rank_index + 1;
                let contribution = (0.9 / (RRF_K + rank as f32)) + (normalized_score * 0.03);
                let candidate = GrRetrievalCandidate {
                    chunk_id: chunk.id.clone(),
                    source_id: chunk.source_id.clone(),
                    retriever: format!("dense:{model}"),
                    subquery_id: "subq_primary".to_string(),
                    raw_score,
                    normalized_score,
                    rank,
                    matched_terms,
                    reason: "dense similarity from indexed source chunk".to_string(),
                };
                merge_candidate(&mut accumulators, chunk, candidate, "primary", contribution);
            }
        }
    }

    let mut ranked = accumulators
        .into_values()
        .map(|acc| RankedEvidenceChunk {
            chunk: acc.chunk,
            fused_score: acc.fused_score,
            best_normalized_score: acc.best_normalized_score,
            best_purpose: acc.best_purpose,
            candidate_records: acc.candidate_records,
        })
        .collect::<Vec<_>>();
    ranked.sort_by(|left, right| {
        right
            .fused_score
            .partial_cmp(&left.fused_score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| left.chunk.updated_at.cmp(&right.chunk.updated_at).reverse())
    });
    ranked
}

fn merge_candidate(
    accumulators: &mut HashMap<String, CandidateAccumulator>,
    chunk: &GrChunk,
    candidate: GrRetrievalCandidate,
    purpose: &str,
    contribution: f32,
) {
    let entry = accumulators
        .entry(chunk.id.clone())
        .or_insert_with(|| CandidateAccumulator {
            chunk: chunk.clone(),
            fused_score: 0.0,
            best_normalized_score: 0.0,
            best_purpose: purpose.to_string(),
            candidate_records: Vec::new(),
        });
    entry.fused_score += contribution;
    if candidate.normalized_score > entry.best_normalized_score {
        entry.best_normalized_score = candidate.normalized_score;
        entry.best_purpose = purpose.to_string();
    }
    entry.candidate_records.push(candidate);
}

fn select_evidence_chunks(
    ranked: &[RankedEvidenceChunk],
    required_citation_ids: &HashSet<String>,
    query_plan: &GrQueryPlan,
    limit: usize,
) -> Vec<GrChunk> {
    let mut selected = Vec::new();
    let mut selected_chunk_ids = HashSet::new();
    let mut per_source: HashMap<String, usize> = HashMap::new();
    let max_per_source = if limit <= 4 { 2 } else { 3 };

    for ranked_chunk in ranked {
        if !required_citation_ids.contains(&citation_id_for_chunk(&ranked_chunk.chunk)) {
            continue;
        }
        if selected_chunk_ids.insert(ranked_chunk.chunk.id.clone()) {
            *per_source
                .entry(ranked_chunk.chunk.source_id.clone())
                .or_insert(0) += 1;
            selected.push(ranked_chunk.chunk.clone());
            if selected.len() == limit {
                return selected;
            }
        }
    }

    let mut deferred = Vec::new();
    for ranked_chunk in ranked {
        if selected_chunk_ids.contains(&ranked_chunk.chunk.id) {
            continue;
        }
        if ranked_chunk.best_normalized_score < MIN_SELECTED_NORMALIZED_SCORE
            || !ranked_chunk_has_enough_coverage(ranked_chunk, query_plan)
        {
            continue;
        }
        let count = per_source
            .get(&ranked_chunk.chunk.source_id)
            .copied()
            .unwrap_or(0);
        if count < max_per_source {
            selected_chunk_ids.insert(ranked_chunk.chunk.id.clone());
            per_source.insert(ranked_chunk.chunk.source_id.clone(), count + 1);
            selected.push(ranked_chunk.chunk.clone());
        } else {
            deferred.push(ranked_chunk.chunk.clone());
        }
        if selected.len() == limit {
            return selected;
        }
    }

    if selected.is_empty() {
        if let Some(ranked_chunk) = ranked.first() {
            selected_chunk_ids.insert(ranked_chunk.chunk.id.clone());
            selected.push(ranked_chunk.chunk.clone());
        }
    }

    for chunk in deferred {
        if selected_chunk_ids.insert(chunk.id.clone()) {
            selected.push(chunk);
        }
        if selected.len() == limit {
            break;
        }
    }

    selected
}

fn ranked_chunk_has_enough_coverage(
    ranked_chunk: &RankedEvidenceChunk,
    query_plan: &GrQueryPlan,
) -> bool {
    let required_matches = if significant_query_terms(&query_plan.original_query).len() <= 1 {
        1
    } else {
        2
    };
    ranked_chunk
        .candidate_records
        .iter()
        .any(|candidate| candidate.matched_terms.len() >= required_matches)
}

/// Stitched evidence text keyed by citation id: each selected chunk grows to
/// include its same-source, same-version neighbors (chunk_index +/- 1).
/// Citation identity, anchors, and excerpts stay chunk-scoped; only
/// GrEvidenceItem.packed_text carries the stitched text.
fn stitch_adjacent_chunks(selected: &[GrChunk], all_chunks: &[GrChunk]) -> HashMap<String, String> {
    let selected_ids = selected
        .iter()
        .map(|chunk| chunk.id.as_str())
        .collect::<HashSet<_>>();
    let by_position = all_chunks
        .iter()
        .map(|chunk| ((chunk.source_id.as_str(), chunk.chunk_index), chunk))
        .collect::<HashMap<_, _>>();

    let mut stitched = HashMap::new();
    for chunk in selected {
        let current = stitch_words(&chunk.content);
        if current.is_empty() || current.len() >= STITCH_WORD_CAP {
            continue;
        }
        // Neighbors that are themselves selected already appear as their own
        // evidence items, so stitching them in would duplicate evidence.
        let neighbor = |offset: i64| {
            by_position
                .get(&(chunk.source_id.as_str(), chunk.chunk_index + offset))
                .filter(|neighbor| neighbor.source_version_hash == chunk.source_version_hash)
                .filter(|neighbor| {
                    super::gr_citations::citation_page(neighbor)
                        == super::gr_citations::citation_page(chunk)
                })
                .filter(|neighbor| !selected_ids.contains(neighbor.id.as_str()))
                .map(|neighbor| stitch_words(&neighbor.content))
                .filter(|words| !words.is_empty())
        };
        let previous = neighbor(-1);
        let next = neighbor(1);
        let neighbor_count = usize::from(previous.is_some()) + usize::from(next.is_some());
        if neighbor_count == 0 {
            continue;
        }
        let per_neighbor_budget = (STITCH_WORD_CAP - current.len()) / neighbor_count;
        let mut words = match previous {
            Some(previous) => {
                // The merged tail of length current.len() is exactly the
                // selected chunk; anything before it is previous-chunk context.
                let merged = merge_with_overlap(previous, &current);
                let keep = (current.len() + per_neighbor_budget).min(merged.len());
                merged[merged.len() - keep..].to_vec()
            }
            None => current.clone(),
        };
        if let Some(next) = next {
            let cap = words.len() + per_neighbor_budget;
            words = merge_with_overlap(words, &next);
            words.truncate(cap);
        }
        if words.len() > current.len() {
            stitched.insert(citation_id_for_chunk(chunk), words.join(" "));
        }
    }
    stitched
}

/// Join two word sequences, dropping the longest verbatim run (up to
/// STITCH_OVERLAP_WINDOW words) shared by `left`'s tail and `right`'s head,
/// so overlapping chunk windows do not repeat text.
fn merge_with_overlap<'a>(mut left: Vec<&'a str>, right: &[&'a str]) -> Vec<&'a str> {
    let window = STITCH_OVERLAP_WINDOW.min(left.len()).min(right.len());
    let overlap = (1..=window)
        .rev()
        .find(|&len| left[left.len() - len..] == right[..len])
        .unwrap_or(0);
    left.extend_from_slice(&right[overlap..]);
    left
}

fn stitch_words(content: &str) -> Vec<&str> {
    content.split_whitespace().collect()
}

fn build_evidence_items(
    citations: &[ConversationCitation],
    ranked: &[RankedEvidenceChunk],
    contradiction_citation_ids: &HashSet<String>,
    query_plan: &GrQueryPlan,
    stitched_texts: &HashMap<String, String>,
) -> Vec<GrEvidenceItem> {
    let ranked_by_citation_id = ranked
        .iter()
        .map(|ranked| (citation_id_for_chunk(&ranked.chunk), ranked))
        .collect::<HashMap<_, _>>();
    citations
        .iter()
        .map(|citation| {
            let ranked = ranked_by_citation_id.get(&citation.id);
            let score = ranked
                .map(|ranked| ranked.best_normalized_score)
                .unwrap_or(0.5);
            let support_strength = support_strength_for_score(score);
            let mut citation = citation.clone();
            citation.support_strength = support_strength.clone();
            GrEvidenceItem {
                role: evidence_role_for(
                    ranked
                        .map(|ranked| ranked.best_purpose.as_str())
                        .unwrap_or("primary"),
                    contradiction_citation_ids.contains(&citation.id),
                    query_plan,
                ),
                relevance_score: score,
                support_strength,
                parent_chunk_id: None,
                packed_text: Some(
                    stitched_texts
                        .get(&citation.id)
                        .cloned()
                        .unwrap_or_else(|| citation.excerpt.clone()),
                ),
                citation,
            }
        })
        .collect()
}

fn evidence_role_for(
    purpose: &str,
    required_for_contradiction: bool,
    query_plan: &GrQueryPlan,
) -> String {
    if required_for_contradiction {
        return "contradiction".to_string();
    }
    match purpose {
        "opposing" => "counterevidence".to_string(),
        "entity" => "direct_support".to_string(),
        "source_routing" => "source_summary".to_string(),
        _ if query_plan.requires_table_extraction => "table_row".to_string(),
        _ => "direct_support".to_string(),
    }
}

fn support_strength_for_score(score: f32) -> String {
    if score >= 0.72 {
        "strong"
    } else if score >= 0.34 {
        "medium"
    } else {
        "weak"
    }
    .to_string()
}

fn matched_terms(profile: &QueryProfile, chunk: &GrChunk) -> Vec<String> {
    let chunk_terms = chunk
        .token_terms
        .iter()
        .map(String::as_str)
        .collect::<HashSet<_>>();
    profile
        .expanded_terms
        .iter()
        .filter(|term| !QUERY_STOPWORDS.contains(&term.as_str()))
        .filter(|term| chunk_terms.contains(term.as_str()))
        .take(16)
        .cloned()
        .collect()
}

fn normalize_score(score: f32, max_score: f32) -> f32 {
    if max_score <= 0.0 {
        0.0
    } else {
        (score / max_score).clamp(0.0, 1.0)
    }
}

fn significant_query_terms(query: &str) -> Vec<String> {
    tokenize_exact(query)
        .into_iter()
        .filter(|term| !QUERY_STOPWORDS.contains(&term.as_str()))
        .filter(|term| term.len() > 3 || term.chars().any(|ch| ch.is_ascii_digit()))
        .take(12)
        .collect()
}

fn citation_id_for_chunk(chunk: &GrChunk) -> String {
    format!("kc_{}_{}", chunk.source_id, chunk.chunk_index + 1)
}

fn contains_any(value: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| value.contains(needle))
}

fn normalize_for_compare(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn sorted_ids(ids: impl Iterator<Item = String>) -> Vec<String> {
    let mut ids = ids.collect::<Vec<_>>();
    ids.sort();
    ids
}

const QUERY_STOPWORDS: &[&str] = &[
    "about", "after", "and", "before", "between", "could", "does", "from", "have", "into",
    "source", "sources", "that", "the", "their", "there", "these", "this", "what", "when", "where",
    "which", "with", "would",
];

fn filter_chunks_by_policy(
    project_id: &str,
    chunks: Vec<GrChunk>,
    policy: &GrSourcePolicy,
) -> Result<Vec<GrChunk>, Box<dyn std::error::Error + Send + Sync>> {
    let selected_source_ids: HashSet<&str> = policy
        .selected_source_ids
        .iter()
        .map(String::as_str)
        .collect();
    let sources = list_sources(project_id)?;
    let project_web_domains = web_source_domains(&sources);
    let allowed_source_ids: HashSet<String> = sources
        .into_iter()
        .filter(|source| source_allowed_by_policy(source, policy, &project_web_domains))
        .filter(|source| {
            selected_source_ids.is_empty() || selected_source_ids.contains(source.id.as_str())
        })
        .map(|source| source.id)
        .collect();

    Ok(chunks
        .into_iter()
        .filter(|chunk| allowed_source_ids.contains(&chunk.source_id))
        .collect())
}

pub fn save_page(page: &GrPage) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    db::with_db(|conn| {
        conn.execute(
            "INSERT OR REPLACE INTO gr_pages (
                id, project_id, title, body, status, source_ids_json, claim_ids_json, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            rusqlite::params![
                page.id,
                page.project_id,
                page.title,
                page.body,
                page.status,
                serde_json::to_string(&page.source_ids)?,
                serde_json::to_string(&page.claim_ids)?,
                page.updated_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    })
}

fn list_pages(project_id: &str) -> Result<Vec<GrPage>, Box<dyn std::error::Error + Send + Sync>> {
    db::with_db(|conn| {
        let mut stmt = conn.prepare(
            "SELECT id, project_id, title, body, status, source_ids_json, claim_ids_json, updated_at
             FROM gr_pages WHERE project_id = ? ORDER BY updated_at DESC",
        )?;
        let rows = stmt.query_map([project_id], |row| {
            let source_ids_json: String = row.get(5)?;
            let claim_ids_json: String = row.get(6)?;
            let updated_at: String = row.get(7)?;
            Ok(GrPage {
                id: row.get(0)?,
                project_id: row.get(1)?,
                title: row.get(2)?,
                body: row.get(3)?,
                status: row.get(4)?,
                source_ids: serde_json::from_str(&source_ids_json).unwrap_or_default(),
                claim_ids: serde_json::from_str(&claim_ids_json).unwrap_or_default(),
                updated_at: parse_datetime(&updated_at),
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
}

fn save_memo(memo: &GrMemoDraft) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    db::with_db(|conn| {
        conn.execute(
            "INSERT OR REPLACE INTO gr_memos (
                id, project_id, title, body, artifact_type, citation_ids_json, source_ids_json, metadata_json, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            rusqlite::params![
                memo.id,
                memo.project_id,
                memo.title,
                memo.body,
                memo.artifact_type,
                serde_json::to_string(&memo.citation_ids)?,
                serde_json::to_string(&memo.source_ids)?,
                serde_json::to_string(&memo.metadata)?,
                memo.updated_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    })
}

pub fn default_source_policy(project_id: &str) -> GrSourcePolicy {
    GrSourcePolicy {
        project_id: project_id.to_string(),
        web_access: "any_domain".to_string(),
        connector_access: "connected".to_string(),
        allow_local_files: true,
        allow_pasted_text: true,
        allow_web_search: false,
        include_default_trusted: true,
        selected_source_ids: Vec::new(),
        allowed_domains: Vec::new(),
        blocked_domains: Vec::new(),
        updated_at: Utc::now(),
    }
}

pub fn get_source_policy(
    project_id: &str,
) -> Result<GrSourcePolicy, Box<dyn std::error::Error + Send + Sync>> {
    Ok(find_source_policy(project_id)?.unwrap_or_else(|| default_source_policy(project_id)))
}

/// The saved source policy for a project, or `None` when the user has never
/// saved one. Callers that need to distinguish "unset" from a saved policy
/// (Grounded Research trusted-only defaults, the popover unset probe) use
/// this; everything else goes through `get_source_policy`.
pub fn find_source_policy(
    project_id: &str,
) -> Result<Option<GrSourcePolicy>, Box<dyn std::error::Error + Send + Sync>> {
    db::with_db(|conn| {
        let policy = conn
            .query_row(
                "SELECT project_id, web_access, connector_access, allow_local_files, allow_pasted_text,
                        allow_web_search, allowed_domains_json, blocked_domains_json, updated_at,
                        selected_source_ids_json, include_default_trusted
                 FROM gr_source_policies WHERE project_id = ?",
                [project_id],
                |row| {
                    let allowed_domains_json: String = row.get(6)?;
                    let blocked_domains_json: String = row.get(7)?;
                    let updated_at: String = row.get(8)?;
                    let selected_source_ids_json: String =
                        row.get(9).unwrap_or_else(|_| "[]".to_string());
                    Ok(GrSourcePolicy {
                        project_id: row.get(0)?,
                        web_access: row.get(1)?,
                        connector_access: row.get(2)?,
                        allow_local_files: row.get::<_, i64>(3)? != 0,
                        allow_pasted_text: row.get::<_, i64>(4)? != 0,
                        allow_web_search: row.get::<_, i64>(5)? != 0,
                        include_default_trusted: row.get::<_, i64>(10).unwrap_or(1) != 0,
                        selected_source_ids: serde_json::from_str(&selected_source_ids_json)
                            .unwrap_or_default(),
                        allowed_domains: serde_json::from_str(&allowed_domains_json)
                            .unwrap_or_default(),
                        blocked_domains: serde_json::from_str(&blocked_domains_json)
                            .unwrap_or_default(),
                        updated_at: parse_datetime(&updated_at),
                    })
                },
            )
            .optional()?;

        Ok(policy)
    })
}

pub fn save_source_policy(
    policy: &GrSourcePolicy,
) -> Result<GrSourcePolicy, Box<dyn std::error::Error + Send + Sync>> {
    let mut normalized = policy.clone();
    normalized.web_access = match normalized.web_access.as_str() {
        "off" | "approved_domains" | "any_domain" => normalized.web_access,
        _ => "approved_domains".to_string(),
    };
    normalized.connector_access = match normalized.connector_access.as_str() {
        "off" | "connected" => normalized.connector_access,
        _ => "connected".to_string(),
    };
    normalized.selected_source_ids = normalize_id_list(&normalized.selected_source_ids);
    normalized.allowed_domains = normalize_domain_list(&normalized.allowed_domains);
    normalized.blocked_domains = normalize_domain_list(&normalized.blocked_domains);
    normalized.updated_at = Utc::now();

    db::with_db(|conn| {
        conn.execute(
            "INSERT OR REPLACE INTO gr_source_policies (
                project_id, web_access, connector_access, allow_local_files, allow_pasted_text,
                allow_web_search, allowed_domains_json, blocked_domains_json, updated_at,
                selected_source_ids_json, include_default_trusted
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            rusqlite::params![
                normalized.project_id,
                normalized.web_access,
                normalized.connector_access,
                normalized.allow_local_files as i64,
                normalized.allow_pasted_text as i64,
                normalized.allow_web_search as i64,
                serde_json::to_string(&normalized.allowed_domains)?,
                serde_json::to_string(&normalized.blocked_domains)?,
                normalized.updated_at.to_rfc3339(),
                serde_json::to_string(&normalized.selected_source_ids)?,
                normalized.include_default_trusted as i64,
            ],
        )?;
        Ok(())
    })?;

    Ok(normalized)
}

pub fn snapshot(project_id: &str) -> Result<GrSnapshot, Box<dyn std::error::Error + Send + Sync>> {
    let sources = list_sources(project_id)?;
    let chunks = ensure_project_chunks(project_id)?;
    let source_policy = get_source_policy(project_id)?;
    let filtered_chunks = filter_chunks_by_policy(project_id, chunks.clone(), &source_policy)?;
    let citations = chunks_to_citations(
        &filtered_chunks.iter().take(8).cloned().collect::<Vec<_>>(),
        "",
    );
    let claims = build_claims(&citations, "");
    let pages = list_pages(project_id)?;

    Ok(GrSnapshot {
        project_id: project_id.to_string(),
        sources,
        chunks,
        source_policy,
        citations,
        claims,
        pages,
    })
}

pub fn create_source(
    project_id: &str,
    source_type: &str,
    title: &str,
    locator: &str,
    content: &str,
) -> GrSource {
    let now = Utc::now();
    let content_hash = stable_content_hash(content);
    GrSource {
        id: format!("ks_{}", Uuid::new_v4()),
        project_id: project_id.to_string(),
        source_type: source_type.to_string(),
        title: title.trim().to_string(),
        locator: locator.to_string(),
        content: content.to_string(),
        summary: summarize(content),
        status: "indexed".to_string(),
        metadata: Some(GrSourceMetadata {
            source_id: String::new(),
            project_id: project_id.to_string(),
            content_hash,
            locator_canonical: canonical_locator(locator),
            provider: None,
            external_item_id: None,
            mime_type: None,
            byte_size: (!content.is_empty()).then_some(content.len() as i64),
            modified_at: None,
            materialized_path: None,
            imported_at: now,
            extraction_backend: extraction_backend_for_source_type(source_type),
            extraction_quality: json!({
                "chars": content.chars().count(),
                "estimatedTokens": ((content.chars().count() as f32) / 4.0).ceil() as usize,
                "hasText": !content.trim().is_empty(),
            }),
            source_policy_snapshot: json!({ "sourceType": source_type }),
            static_snapshot: source_type == "cloud",
        }),
        created_at: now,
        updated_at: now,
    }
}

pub fn analyze(
    project_id: &str,
    query: &str,
    mode: &str,
) -> Result<GrAnalysis, Box<dyn std::error::Error + Send + Sync>> {
    let evidence = build_evidence_set(project_id, query, mode, None, None, DEFAULT_EVIDENCE_LIMIT)?;
    Ok(analysis_from_evidence_build(query, mode, evidence))
}

pub fn analyze_in_scope_with_options(
    project_id: &str,
    query: &str,
    mode: &str,
    source_filters: Option<&[String]>,
    embedding: Option<(&str, &[f32])>,
    limit: usize,
) -> Result<GrAnalysis, Box<dyn std::error::Error + Send + Sync>> {
    let scope_ids = resolve_source_scope(project_id, source_filters)?;
    let evidence = build_evidence_set(
        project_id,
        query,
        mode,
        scope_ids.as_ref(),
        embedding,
        limit,
    )?;
    Ok(analysis_from_evidence_build(query, mode, evidence))
}

pub fn analyze_source_ids(
    project_id: &str,
    query: &str,
    mode: &str,
    source_ids: &[String],
) -> Result<GrAnalysis, Box<dyn std::error::Error + Send + Sync>> {
    let source_scope = source_ids.iter().cloned().collect::<HashSet<_>>();
    let evidence = build_evidence_set(
        project_id,
        query,
        mode,
        Some(&source_scope),
        None,
        DEFAULT_EVIDENCE_LIMIT,
    )?;
    Ok(analysis_from_evidence_build(query, mode, evidence))
}

pub fn analyze_with_embedding(
    project_id: &str,
    query: &str,
    mode: &str,
    model: &str,
    query_embedding: &[f32],
) -> Result<GrAnalysis, Box<dyn std::error::Error + Send + Sync>> {
    let evidence = build_evidence_set(
        project_id,
        query,
        mode,
        None,
        Some((model, query_embedding)),
        DEFAULT_EVIDENCE_LIMIT,
    )?;
    Ok(analysis_from_evidence_build(query, mode, evidence))
}

pub fn retain_analysis_evidence_for_citations(analysis: &mut GrAnalysis) {
    let citations_by_id = analysis
        .citations
        .iter()
        .map(|citation| (citation.id.clone(), citation.clone()))
        .collect::<HashMap<_, _>>();
    analysis
        .evidence_set
        .selected
        .retain(|item| citations_by_id.contains_key(&item.citation.id));
    for item in &mut analysis.evidence_set.selected {
        if let Some(citation) = citations_by_id.get(&item.citation.id) {
            item.citation = citation.clone();
            item.support_strength = citation.support_strength.clone();
        }
    }
    analysis.evidence_set.coverage.selected_count = analysis.evidence_set.selected.len();
    analysis.evidence_set.coverage.unique_source_count = analysis
        .evidence_set
        .selected
        .iter()
        .map(|item| item.citation.source_id.as_str())
        .collect::<HashSet<_>>()
        .len();
    analysis.evidence_set.coverage.has_contradictions =
        !detect_contradictions(&analysis.citations, &analysis.query).is_empty();
    analysis.contradictions = detect_contradictions(&analysis.citations, &analysis.query);
}

fn resolve_source_scope(
    project_id: &str,
    source_filters: Option<&[String]>,
) -> Result<Option<HashSet<String>>, Box<dyn std::error::Error + Send + Sync>> {
    let Some(source_filters) = source_filters else {
        return Ok(None);
    };
    if source_filters.is_empty() {
        return Ok(None);
    }
    let filters = source_filters
        .iter()
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>();
    if filters.is_empty() {
        return Ok(None);
    }
    let ids = list_sources(project_id)?
        .into_iter()
        .filter(|source| {
            let title = source.title.to_ascii_lowercase();
            let locator = source.locator.to_ascii_lowercase();
            filters.iter().any(|filter| {
                source.id.eq_ignore_ascii_case(filter)
                    || title.contains(filter)
                    || locator.contains(filter)
            })
        })
        .map(|source| source.id)
        .collect::<HashSet<_>>();
    Ok(Some(ids))
}

fn analysis_from_evidence_build(query: &str, mode: &str, evidence: GrEvidenceBuild) -> GrAnalysis {
    let citations = evidence
        .evidence_set
        .selected
        .iter()
        .map(|item| item.citation.clone())
        .collect::<Vec<_>>();
    let claims = build_claims(&citations, query);
    let contradictions = detect_contradictions(&citations, query);
    let unsupported = citations.is_empty();
    let answer = answer_for_citations(mode, &citations, unsupported);

    GrAnalysis {
        query: query.to_string(),
        mode: mode.to_string(),
        answer,
        citations,
        claims,
        contradictions,
        query_plan: evidence.query_plan,
        evidence_set: evidence.evidence_set,
        // Filled in by the caller, which knows which provider ran.
        model_substituted_for: None,
        answered_by: None,
        answer_check_failed: false,
        unsupported,
    }
}

fn answer_for_citations(
    mode: &str,
    citations: &[ConversationCitation],
    unsupported: bool,
) -> String {
    if unsupported {
        return "Not found in sources. Add sources or ask about material already indexed in this project."
            .to_string();
    }

    let mut lines = vec![format!(
        "{} answer grounded in {} source passage{}.",
        mode_label(mode),
        citations.len(),
        if citations.len() == 1 { "" } else { "s" }
    )];
    for (index, citation) in citations.iter().take(4).enumerate() {
        lines.push(format!(
            "{}. {} [{}]",
            index + 1,
            citation.excerpt,
            index + 1
        ));
    }
    lines.join("\n")
}

#[cfg(test)]
pub(crate) fn eval_chunk_indexed(
    project_id: &str,
    source_id: &str,
    title: &str,
    locator: &str,
    content: &str,
    chunk_index: i64,
    source_version_hash: String,
) -> GrChunk {
    GrChunk {
        id: format!("kchunk_{source_id}_{chunk_index}"),
        project_id: project_id.to_string(),
        source_id: source_id.to_string(),
        chunk_index,
        title: title.to_string(),
        locator: locator.to_string(),
        content: content.to_string(),
        bbox: None,
        parent_chunk_id: None,
        chunk_kind: "atomic".to_string(),
        token_count: content.split_whitespace().count() as i64,
        char_start: None,
        char_end: None,
        anchor: json!({ "locator": locator }),
        heading_path: Vec::new(),
        source_version_hash: Some(source_version_hash),
        extraction_confidence: None,
        token_terms: tokenize(&format!("{title} {content}")),
        created_at: Utc::now(),
        updated_at: Utc::now(),
    }
}

#[cfg(test)]
pub(crate) fn analyze_eval_chunks(
    query: &str,
    mode: &str,
    chunks: Vec<GrChunk>,
    limit: usize,
    embedding: Option<(&str, &[f32])>,
    embedding_records: &HashMap<String, Vec<f32>>,
) -> GrAnalysis {
    let query_plan = build_query_plan(query, mode, Vec::new());
    let ranked = rank_evidence_chunks(&chunks, &query_plan, &[], embedding, embedding_records);
    let broad_chunks = ranked
        .iter()
        .take(BROAD_EVIDENCE_LIMIT)
        .map(|ranked| ranked.chunk.clone())
        .collect::<Vec<_>>();
    let broad_citations = chunks_to_citations_limit(&broad_chunks, query, BROAD_EVIDENCE_LIMIT);
    let broad_contradictions = detect_contradictions(&broad_citations, query);
    let contradiction_citation_ids = if query_plan.requires_contradiction_search {
        broad_contradictions
            .iter()
            .flat_map(|item| [item.citation_a_id.clone(), item.citation_b_id.clone()])
            .collect::<HashSet<_>>()
    } else {
        HashSet::new()
    };
    let selected_chunks =
        select_evidence_chunks(&ranked, &contradiction_citation_ids, &query_plan, limit);
    let stitched_texts = stitch_adjacent_chunks(&selected_chunks, &chunks);
    let citations = chunks_to_citations_limit(&selected_chunks, query, limit.max(1));
    let selected_citation_ids = citations
        .iter()
        .map(|citation| citation.id.clone())
        .collect::<HashSet<_>>();
    let selected = build_evidence_items(
        &citations,
        &ranked,
        &contradiction_citation_ids,
        &query_plan,
        &stitched_texts,
    );
    let evidence_set = GrEvidenceSet {
        id: "kes_eval".to_string(),
        project_id: "eval".to_string(),
        query: query.to_string(),
        candidates: ranked
            .iter()
            .flat_map(|ranked| ranked.candidate_records.clone())
            .take(CANDIDATE_POOL_LIMIT)
            .collect(),
        rejected: ranked
            .iter()
            .filter(|ranked| !selected_citation_ids.contains(&citation_id_for_chunk(&ranked.chunk)))
            .take(12)
            .map(|ranked| GrEvidenceRejection {
                chunk_id: ranked.chunk.id.clone(),
                source_id: ranked.chunk.source_id.clone(),
                reason: "Lower ranked after evidence selection.".to_string(),
                score: ranked.fused_score,
            })
            .collect(),
        coverage: GrCoverageAssessment {
            candidate_count: ranked.len(),
            selected_count: selected.len(),
            unique_source_count: selected
                .iter()
                .map(|item| item.citation.source_id.as_str())
                .collect::<HashSet<_>>()
                .len(),
            has_contradictions: !broad_contradictions.is_empty(),
            missing_evidence: if selected.is_empty() {
                vec!["No indexed passage matched the query.".to_string()]
            } else {
                Vec::new()
            },
        },
        selected,
    };
    analysis_from_evidence_build(
        query,
        mode,
        GrEvidenceBuild {
            query_plan,
            evidence_set,
        },
    )
}

pub fn generate_research_artifact(
    project_id: &str,
    title: &str,
    query: &str,
    artifact_type: &str,
) -> Result<GrMemoDraft, Box<dyn std::error::Error + Send + Sync>> {
    // One-click artifact prompts describe a format rather than a topic. Add
    // the indexed source titles to retrieval so Briefing/Study Guide/etc.
    // actually select project evidence instead of searching for words such as
    // "briefing" or "flashcards" inside the documents.
    let source_titles = list_sources(project_id)?
        .into_iter()
        .map(|source| source.title)
        .filter(|title| !title.trim().is_empty())
        .collect::<Vec<_>>();
    let retrieval_query = if source_titles.is_empty() {
        query.to_string()
    } else {
        format!(
            "{query}\nIndexed source titles: {}",
            source_titles.join("; ")
        )
    };
    let analysis = analyze(project_id, &retrieval_query, "generate")?;
    let now = Utc::now();
    let body = research_artifact_body(title, artifact_type, &analysis);
    let memo = GrMemoDraft {
        id: format!("km_{}", Uuid::new_v4()),
        project_id: project_id.to_string(),
        title: title.to_string(),
        body,
        artifact_type: artifact_type.to_string(),
        citation_ids: analysis
            .citations
            .iter()
            .map(|citation| citation.id.clone())
            .collect(),
        source_ids: analysis
            .citations
            .iter()
            .map(|citation| citation.source_id.clone())
            .collect::<HashSet<_>>()
            .into_iter()
            .collect(),
        metadata: serde_json::json!({
            "query": query,
            "retrievalQuery": retrieval_query,
            "mode": analysis.mode,
            "unsupported": analysis.unsupported,
            "citationCount": analysis.citations.len(),
        }),
        updated_at: now,
    };
    save_memo(&memo)?;
    Ok(memo)
}

fn mode_label(mode: &str) -> &'static str {
    match mode {
        "ask" => "Grounded",
        "deep_research" => "Deep Research",
        "generate" => "Generated",
        "monitor" => "Monitoring",
        _ => "Analytical",
    }
}

fn parse_datetime(value: &str) -> DateTime<Utc> {
    chrono::DateTime::parse_from_rfc3339(value)
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now())
}

pub fn get_page(
    project_id: &str,
    page_id: &str,
) -> Result<Option<GrPage>, Box<dyn std::error::Error + Send + Sync>> {
    db::with_db(|conn| {
        conn.query_row(
            "SELECT id, project_id, title, body, status, source_ids_json, claim_ids_json, updated_at
             FROM gr_pages WHERE project_id = ? AND id = ?",
            [project_id, page_id],
            |row| {
                let source_ids_json: String = row.get(5)?;
                let claim_ids_json: String = row.get(6)?;
                let updated_at: String = row.get(7)?;
                Ok(GrPage {
                    id: row.get(0)?,
                    project_id: row.get(1)?,
                    title: row.get(2)?,
                    body: row.get(3)?,
                    status: row.get(4)?,
                    source_ids: serde_json::from_str(&source_ids_json).unwrap_or_default(),
                    claim_ids: serde_json::from_str(&claim_ids_json).unwrap_or_default(),
                    updated_at: parse_datetime(&updated_at),
                })
            },
        )
        .optional()
        .map_err(Into::into)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_note_refresh_is_guarded_atomic_and_preserves_originals() {
        let mut evidence = Vec::new();
        for repeat in 1..=3 {
            for condition in [
                "refresh",
                "stale_source",
                "stale_chunk",
                "stale_metadata",
                "rollback",
            ] {
                let root = tempfile::Builder::new()
                    .prefix("glasswork-legacy-metadata-")
                    .tempdir()
                    .unwrap()
                    .keep();
                let conn = Connection::open(root.join("database.sqlite")).unwrap();
                db::run_migrations(&conn).unwrap();
                conn.execute_batch("PRAGMA foreign_keys=ON").unwrap();
                insert_test_project(&conn);
                let source=create_source("project","note","Synthetic report","manual:text","Published 2026-03-02\nReporting period: FY2025\nUnits: EUR millions\nRevenue 12");
                save_source_record_conn(&conn, &source).unwrap();
                let fresh = chunk_source(&source);
                let mut old = fresh.clone();
                for chunk in &mut old {
                    chunk.content = chunk
                        .content
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ");
                    chunk.anchor = json!({"locator":source.locator});
                }
                replace_chunks_for_source_conn(&conn, &source.id, &old, None).unwrap();
                conn.execute("INSERT INTO gr_chunk_embeddings(chunk_id,project_id,model,vector_json,updated_at) VALUES (?,'project','synthetic','[1.0]',?)",rusqlite::params![old[0].id,source.updated_at.to_rfc3339()]).unwrap();
                let replacement = legacy_note_chunk_refresh(&source, &old).unwrap();
                assert!(legacy_note_chunk_refresh(&source, &fresh).is_none());
                let mut changed = source.clone();
                changed.content.push('!');
                assert!(legacy_note_chunk_refresh(&changed, &old).is_none());
                let mut parsed = old.clone();
                parsed[0].char_start = Some(0);
                assert!(legacy_note_chunk_refresh(&source, &parsed).is_none());
                match condition {
                    "stale_source"=>{conn.execute("UPDATE gr_sources SET content='new user content' WHERE id=?",[&source.id]).unwrap();},
                    "stale_chunk"=>{conn.execute("UPDATE gr_chunks SET content='new derived content' WHERE id=?",[&old[0].id]).unwrap();},
                    "stale_metadata"=>{conn.execute("UPDATE gr_source_metadata SET content_hash='changed-version' WHERE source_id=?",[&source.id]).unwrap();},
                    "rollback"=>conn.execute_batch("CREATE TEMP TRIGGER fail_refresh BEFORE INSERT ON gr_chunks BEGIN SELECT RAISE(ABORT,'synthetic write failure'); END;").unwrap(),
                    _=>{}
                }
                let source_before: (String, String) = conn
                    .query_row(
                        "SELECT content,updated_at FROM gr_sources WHERE id=?",
                        [&source.id],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .unwrap();
                let text_before: String = conn
                    .query_row(
                        "SELECT content FROM gr_chunks WHERE id=?",
                        [&old[0].id],
                        |row| row.get(0),
                    )
                    .unwrap();
                let result = replace_chunks_for_source_conn(
                    &conn,
                    &source.id,
                    &replacement,
                    Some((&source, &old)),
                );
                assert_eq!(result.is_ok(), condition == "refresh", "{condition}");
                let source_after: (String, String) = conn
                    .query_row(
                        "SELECT content,updated_at FROM gr_sources WHERE id=?",
                        [&source.id],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .unwrap();
                assert_eq!(source_before, source_after);
                let text_after: String = conn
                    .query_row(
                        "SELECT content FROM gr_chunks WHERE id=?",
                        [&old[0].id],
                        |row| row.get(0),
                    )
                    .unwrap();
                let embeddings: i64 = conn
                    .query_row("SELECT COUNT(*) FROM gr_chunk_embeddings", [], |row| {
                        row.get(0)
                    })
                    .unwrap();
                if condition == "refresh" {
                    assert_eq!(text_after, source.content);
                    assert_eq!(embeddings, 0);
                } else {
                    assert_eq!(text_after, text_before);
                    assert_eq!(embeddings, 1);
                }
                assert_eq!(
                    conn.query_row("PRAGMA integrity_check", [], |row| row.get::<_, String>(0))
                        .unwrap(),
                    "ok"
                );
                drop(conn);
                let reopened = Connection::open(root.join("database.sqlite")).unwrap();
                assert_eq!(
                    reopened
                        .query_row(
                            "SELECT content FROM gr_chunks WHERE id=?",
                            [&old[0].id],
                            |row| row.get::<_, String>(0)
                        )
                        .unwrap(),
                    text_after
                );
                evidence
                    .push(json!({"condition":condition,"repeat":repeat,"root":root,"passed":true}));
            }
        }
        if let Ok(path) = std::env::var("GLASSWORK_LEGACY_METADATA_RESULTS") {
            std::fs::write(path, serde_json::to_vec_pretty(&evidence).unwrap()).unwrap();
        }
    }

    #[test]
    fn indexed_models_prioritize_coverage_then_semantic_over_hash() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE gr_chunk_embeddings (project_id TEXT, model TEXT)")
            .unwrap();
        let hash = super::super::gr_local_embed::LOCAL_EMBEDDING_MODEL;
        for (project, model, count) in [
            ("project", hash, 3),
            ("project", "native:complete", 3),
            ("project", "ollama:partial", 2),
            ("unrelated", "native:other", 100),
        ] {
            for _ in 0..count {
                conn.execute(
                    "INSERT INTO gr_chunk_embeddings VALUES (?, ?)",
                    [project, model],
                )
                .unwrap();
            }
        }
        assert_eq!(
            indexed_embedding_models_conn(&conn, "project").unwrap(),
            vec!["native:complete", hash, "ollama:partial"]
        );
        conn.execute(
            "DELETE FROM gr_chunk_embeddings WHERE model = 'native:complete'",
            [],
        )
        .unwrap();
        assert_eq!(
            indexed_embedding_models_conn(&conn, "project").unwrap(),
            vec![hash, "ollama:partial"]
        );
    }

    fn test_chunk(source_id: &str, title: &str, content: &str) -> GrChunk {
        GrChunk {
            id: format!("chunk_{source_id}"),
            project_id: "project".to_string(),
            source_id: source_id.to_string(),
            chunk_index: 0,
            title: title.to_string(),
            locator: format!("local:{source_id}"),
            content: content.to_string(),
            bbox: None,
            parent_chunk_id: None,
            chunk_kind: "atomic".to_string(),
            token_count: content.split_whitespace().count() as i64,
            char_start: None,
            char_end: None,
            anchor: json!({ "locator": format!("local:{source_id}") }),
            heading_path: Vec::new(),
            source_version_hash: Some(stable_content_hash(content)),
            extraction_confidence: None,
            token_terms: tokenize(&format!("{title} {content}")),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    fn indexed_chunk(source_id: &str, index: i64, content: &str) -> GrChunk {
        GrChunk {
            id: format!("chunk_{source_id}_{index}"),
            chunk_index: index,
            source_version_hash: Some("v1".to_string()),
            ..test_chunk(source_id, "Doc", content)
        }
    }

    #[test]
    fn citation_source_locator_separates_source_from_retrieval_anchor() {
        assert_eq!(
            citation_source_locator("https://en.wikipedia.org/wiki/Jannik_Sinner page 2 chunk 7"),
            "https://en.wikipedia.org/wiki/Jannik_Sinner"
        );
        assert_eq!(
            citation_source_locator("https://example.com/video timecode 00:01:05-00:01:20 chunk 4"),
            "https://example.com/video"
        );
        assert_eq!(
            citation_source_locator("/tmp/report chunk notes.pdf chunk 3"),
            "/tmp/report chunk notes.pdf"
        );
    }

    fn insert_test_project(conn: &Connection) {
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT OR REPLACE INTO projects (
                id, name, working_directory, created_at, last_activity_at
            ) VALUES ('project', 'Project', '/tmp/project', ?1, ?1)",
            [now],
        )
        .expect("insert test project");
    }

    #[test]
    fn materialized_path_round_trips_through_metadata() {
        let conn = Connection::open_in_memory().expect("open in-memory db");
        db::run_migrations(&conn).expect("migrations apply");
        insert_test_project(&conn);

        let mut source = create_source(
            "project",
            "pdf",
            "Report",
            "/tmp/project/sources/report.pdf",
            "body text",
        );
        if let Some(metadata) = source.metadata.as_mut() {
            metadata.materialized_path = Some("/tmp/project/sources/report.pdf".to_string());
        }
        save_source_record_conn(&conn, &source).expect("save source");

        let sources = list_sources_conn(&conn, "project").expect("list sources");
        assert_eq!(sources.len(), 1);
        assert_eq!(
            sources[0]
                .metadata
                .as_ref()
                .and_then(|metadata| metadata.materialized_path.as_deref()),
            Some("/tmp/project/sources/report.pdf")
        );
        // A source that never materialized keeps None, not empty string.
        let plain = create_source("project", "web", "Page", "https://example.com", "text");
        save_source_record_conn(&conn, &plain).expect("save plain");
        let sources = list_sources_conn(&conn, "project").expect("list again");
        let web = sources
            .iter()
            .find(|source| source.source_type == "web")
            .expect("web source");
        assert_eq!(
            web.metadata
                .as_ref()
                .and_then(|metadata| metadata.materialized_path.clone()),
            None
        );
    }

    #[test]
    fn source_upsert_reuses_canonical_locator_and_reports_unchanged_content() {
        let conn = Connection::open_in_memory().expect("open in-memory db");
        db::run_migrations(&conn).expect("migrations apply");
        insert_test_project(&conn);

        let original = create_source(
            "project",
            "markdown",
            "Plan",
            "/tmp/project/plan.md",
            "Initial plan.",
        );
        save_source_record_conn(&conn, &original).expect("save original source");

        let unchanged = prepare_source_upsert_conn(
            &conn,
            create_source(
                "project",
                "markdown",
                "Plan",
                "/tmp/project/plan.md",
                "Initial plan.",
            ),
        )
        .expect("prepare unchanged source");
        assert_eq!(unchanged.source.id, original.id);
        assert_eq!(unchanged.source.created_at, original.created_at);
        assert!(unchanged.content_unchanged);

        let changed = prepare_source_upsert_conn(
            &conn,
            create_source(
                "project",
                "markdown",
                "Plan",
                "/tmp/project/plan.md",
                "Updated plan with new evidence.",
            ),
        )
        .expect("prepare changed source");
        assert_eq!(changed.source.id, original.id);
        assert!(!changed.content_unchanged);
        save_source_record_conn(&conn, &changed.source).expect("save changed source");

        let sources = list_sources_conn(&conn, "project").expect("list project sources");
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].id, original.id);
        assert_eq!(sources[0].content, "Updated plan with new evidence.");
    }

    #[test]
    fn tokenization_expands_football_and_soccer() {
        let football_terms = tokenize("football");
        let soccer_terms = tokenize("soccer");

        assert!(football_terms.contains(&"soccer".to_string()));
        assert!(soccer_terms.contains(&"football".to_string()));
    }

    #[test]
    fn scorer_matches_semantic_aliases() {
        let query_terms = tokenize("football lesson plans");
        let text_terms = tokenize("soccer lesson plans for new players");

        assert!(score_terms(&query_terms, &text_terms) > 0.0);
    }

    #[test]
    fn ranking_prefers_exact_matches_but_keeps_aliases() {
        let query = QueryProfile::new("football lesson plans");
        let exact = test_chunk(
            "exact",
            "Football training",
            "Football lesson plans for advanced players.",
        );
        let alias = test_chunk(
            "alias",
            "Soccer training",
            "Soccer lesson plans for advanced players.",
        );

        assert!(lexical_chunk_score(&query, &exact) > lexical_chunk_score(&query, &alias));
        assert!(lexical_chunk_score(&query, &alias) > 0.0);
    }

    #[test]
    fn fts_bm25_candidates_prefer_indexed_passages() {
        let conn = Connection::open_in_memory().expect("open in-memory db");
        db::run_migrations(&conn).expect("migrations apply");
        if !ensure_fts_schema_conn(&conn).expect("check fts schema") {
            return;
        }
        insert_test_project(&conn);

        let target = test_chunk(
            "alpha",
            "Pricing notes",
            "The zebra pricing model has three tiers for enterprise pilots.",
        );
        let distractor = test_chunk(
            "beta",
            "Onboarding notes",
            "The onboarding guide covers workspace setup and account security.",
        );
        replace_fts_chunks_for_source_conn(&conn, "alpha", std::slice::from_ref(&target))
            .expect("index target");
        replace_fts_chunks_for_source_conn(&conn, "beta", std::slice::from_ref(&distractor))
            .expect("index distractor");

        let query_plan = build_query_plan("zebra pricing model", "ask", Vec::new());
        let allowed_chunk_ids = [target.id.clone(), distractor.id.clone()]
            .into_iter()
            .collect::<HashSet<_>>();
        let candidates =
            fts_candidates_for_query_plan_conn(&conn, "project", &query_plan, &allowed_chunk_ids)
                .expect("fts candidates");

        assert_eq!(
            candidates
                .first()
                .map(|candidate| candidate.chunk_id.as_str()),
            Some(target.id.as_str())
        );
        assert!(candidates[0].raw_score > 0.0);

        let ranked = rank_evidence_chunks(
            &[target.clone(), distractor],
            &query_plan,
            &candidates,
            None,
            &HashMap::new(),
        );
        assert_eq!(
            ranked.first().map(|candidate| candidate.chunk.id.as_str()),
            Some(target.id.as_str())
        );
        assert!(ranked[0]
            .candidate_records
            .iter()
            .any(|candidate| candidate.retriever == "fts5_bm25"));
    }

    #[test]
    fn fts_index_removes_stale_source_rows() {
        let conn = Connection::open_in_memory().expect("open in-memory db");
        db::run_migrations(&conn).expect("migrations apply");
        if !ensure_fts_schema_conn(&conn).expect("check fts schema") {
            return;
        }
        insert_test_project(&conn);

        let chunk = test_chunk(
            "stale",
            "Temporary source",
            "The temporary source mentions aurora forecasting.",
        );
        replace_fts_chunks_for_source_conn(&conn, "stale", std::slice::from_ref(&chunk))
            .expect("index source");
        delete_fts_chunks_for_source_conn(&conn, "stale").expect("delete source fts rows");

        let query_plan = build_query_plan("aurora forecasting", "ask", Vec::new());
        let allowed_chunk_ids = [chunk.id.clone()].into_iter().collect::<HashSet<_>>();
        let candidates =
            fts_candidates_for_query_plan_conn(&conn, "project", &query_plan, &allowed_chunk_ids)
                .expect("fts candidates");

        assert!(candidates.is_empty());
    }

    #[test]
    fn citations_extract_page_slide_and_timecode_anchors() {
        let mut page = test_chunk("pdf", "Report", "[page 7] Revenue increased sharply.");
        page.locator = "local:/report.pdf page 7 chunk 1".to_string();
        let mut slide = test_chunk("deck", "Deck", "[slide 3] Revenue plan.");
        slide.locator = "local:/deck.pptx slide 3 chunk 1".to_string();
        let mut timecode = test_chunk("video", "Video", "[00:01:05-00:01:20] Revenue plan.");
        timecode.locator = "https://example.com/video 00:01:05-00:01:20 chunk 1".to_string();

        let citations = chunks_to_citations(&[page, slide, timecode], "revenue");

        assert_eq!(citations[0].anchor_kind.as_deref(), Some("page"));
        assert_eq!(citations[0].page_number, Some(7));
        assert_eq!(citations[1].anchor_label.as_deref(), Some("Slide 3"));
        assert_eq!(citations[2].anchor_kind.as_deref(), Some("timecode"));
        assert_eq!(citations[2].timecode_start_seconds, Some(65.0));
        assert_eq!(citations[2].timecode_end_seconds, Some(80.0));
    }

    #[test]
    fn contradiction_detection_compares_cross_source_polarity() {
        let positive = ConversationCitation {
            passage_metadata: Default::default(),
            id: "kc_a_1".to_string(),
            source_id: "a".to_string(),
            source_title: "Source A".to_string(),
            location: "a page 1".to_string(),
            anchor_kind: Some("page".to_string()),
            anchor_label: Some("Page 1".to_string()),
            page_number: Some(1),
            slide_number: None,
            timecode_start_seconds: None,
            timecode_end_seconds: None,
            bbox: None,
            passage_text: None,
            excerpt: "The policy allows football training for new members.".to_string(),
            support_strength: "strong".to_string(),
        };
        let negative = ConversationCitation {
            passage_metadata: Default::default(),
            id: "kc_b_1".to_string(),
            source_id: "b".to_string(),
            source_title: "Source B".to_string(),
            location: "b page 2".to_string(),
            anchor_kind: Some("page".to_string()),
            anchor_label: Some("Page 2".to_string()),
            page_number: Some(2),
            slide_number: None,
            timecode_start_seconds: None,
            timecode_end_seconds: None,
            bbox: None,
            passage_text: None,
            excerpt: "The policy prohibits football training for new members.".to_string(),
            support_strength: "strong".to_string(),
        };

        let contradictions =
            detect_contradictions(&[positive, negative], "football training policy");

        assert_eq!(contradictions.len(), 1);
        assert_eq!(contradictions[0].status, "needs_review");
    }

    #[test]
    fn contradiction_detection_flags_required_vs_optional_evidence() {
        let required = ConversationCitation {
            passage_metadata: Default::default(),
            id: "kc_a_1".to_string(),
            source_id: "a".to_string(),
            source_title: "Policy A".to_string(),
            location: "a slide 4".to_string(),
            anchor_kind: Some("slide".to_string()),
            anchor_label: Some("Slide 4".to_string()),
            page_number: None,
            slide_number: Some(4),
            timecode_start_seconds: None,
            timecode_end_seconds: None,
            bbox: None,
            passage_text: None,
            excerpt:
                "The onboarding checklist says identity verification is mandatory for vendors."
                    .to_string(),
            support_strength: "strong".to_string(),
        };
        let optional = ConversationCitation {
            passage_metadata: Default::default(),
            id: "kc_b_1".to_string(),
            source_id: "b".to_string(),
            source_title: "Policy B".to_string(),
            location: "b page 9".to_string(),
            anchor_kind: Some("page".to_string()),
            anchor_label: Some("Page 9".to_string()),
            page_number: Some(9),
            slide_number: None,
            timecode_start_seconds: None,
            timecode_end_seconds: None,
            bbox: None,
            passage_text: None,
            excerpt: "The onboarding checklist says identity verification is optional for vendors."
                .to_string(),
            support_strength: "strong".to_string(),
        };

        let contradictions =
            detect_contradictions(&[required, optional], "identity verification vendors");

        assert_eq!(contradictions.len(), 1);
        assert!(contradictions[0].summary.contains("mandatory"));
    }

    #[test]
    fn ranked_selection_limits_single_source_domination() {
        let now = Utc::now();
        let mut scored = (0..5)
            .map(|index| {
                let mut chunk = test_chunk("source_a", "Alpha", "Exact football lesson plan.");
                chunk.id = format!("chunk_a_{index}");
                chunk.chunk_index = index;
                chunk.updated_at = now;
                (chunk, 1.0 - (index as f32 * 0.01))
            })
            .collect::<Vec<_>>();
        scored.push((test_chunk("source_b", "Beta", "Soccer lesson plan."), 0.6));

        let selected = select_ranked_chunks(&mut scored, 3);
        assert_eq!(
            selected
                .iter()
                .filter(|chunk| chunk.source_id == "source_a")
                .count(),
            2
        );
        assert!(selected.iter().any(|chunk| chunk.source_id == "source_b"));
    }

    #[test]
    fn stitching_keeps_neighbors_only_on_the_cited_page() {
        let mut previous = indexed_chunk("source", 0, "previous page-one context");
        let mut current = indexed_chunk("source", 1, "selected page-one passage");
        let mut next = indexed_chunk("source", 2, "unrelated page-two units");
        previous.anchor = json!({"pageNumber":1});
        current.anchor = json!({"pageNumber":1});
        next.anchor = json!({"pageNumber":2});
        let all = vec![previous, current.clone(), next];
        let stitched = stitch_adjacent_chunks(&[current.clone()], &all);
        let text = &stitched[&citation_id_for_chunk(&current)];
        assert!(text.contains("previous page-one context"));
        assert!(text.contains("selected page-one passage"));
        assert!(!text.contains("page-two"));
    }

    #[test]
    fn stitching_merges_adjacent_neighbors_and_dedups_overlap() {
        let first = indexed_chunk(
            "doc",
            0,
            "Intro context before the policy. The policy applies",
        );
        let middle = indexed_chunk(
            "doc",
            1,
            "The policy applies to padel lessons on weekday courts.",
        );
        let last = indexed_chunk("doc", 2, "Weekend courts follow the tournament schedule.");
        let all = vec![first, middle.clone(), last];

        let stitched = stitch_adjacent_chunks(&[middle], &all);

        assert_eq!(
            stitched.get("kc_doc_2").expect("stitched middle chunk"),
            "Intro context before the policy. The policy applies to padel lessons on weekday \
             courts. Weekend courts follow the tournament schedule."
        );
    }

    #[test]
    fn stitching_skips_neighbors_that_are_selected_themselves() {
        let first = indexed_chunk("doc", 0, "Alpha section text.");
        let second = indexed_chunk("doc", 1, "Beta section text.");

        let stitched = stitch_adjacent_chunks(&[first.clone(), second.clone()], &[first, second]);

        assert!(stitched.is_empty());
    }

    #[test]
    fn stitching_requires_matching_source_version_hash() {
        let first = indexed_chunk("doc", 0, "Alpha section text.");
        let mut second = indexed_chunk("doc", 1, "Beta section text.");
        second.source_version_hash = Some("v2".to_string());

        let stitched = stitch_adjacent_chunks(&[second.clone()], &[first, second]);

        assert!(stitched.is_empty());
    }

    #[test]
    fn stitching_caps_packed_text_at_word_budget() {
        let current_content = vec!["padel"; 100].join(" ");
        let next_content = (0..1000)
            .map(|index| format!("word{index}"))
            .collect::<Vec<_>>()
            .join(" ");
        let all_chunks = vec![
            indexed_chunk("doc", 0, &current_content),
            indexed_chunk("doc", 1, &next_content),
        ];

        let stitched = stitch_adjacent_chunks(std::slice::from_ref(&all_chunks[0]), &all_chunks);

        let text = stitched.get("kc_doc_1").expect("stitched chunk");
        assert_eq!(text.split_whitespace().count(), STITCH_WORD_CAP);
    }

    #[test]
    fn eval_analysis_packs_stitched_neighbor_context() {
        let chunks = vec![
            indexed_chunk(
                "manual",
                0,
                "Court maintenance happens every Monday morning.",
            ),
            indexed_chunk(
                "manual",
                1,
                "Padel lesson refund requests need 24 hour notice before the booked slot.",
            ),
            indexed_chunk("manual", 2, "Late cancellations are charged the full fee."),
        ];

        let analysis = analyze_eval_chunks(
            "padel lesson refund notice",
            "ask",
            chunks,
            1,
            None,
            &HashMap::new(),
        );

        let item = &analysis.evidence_set.selected[0];
        assert_eq!(item.citation.id, "kc_manual_2");
        let packed = item.packed_text.as_deref().expect("packed text");
        assert!(packed.contains("Court maintenance"));
        assert!(packed.contains("Late cancellations"));
        assert!(item.citation.excerpt.contains("refund"));
        assert!(!item.citation.excerpt.contains("maintenance"));
    }

    #[test]
    fn eval_analysis_honors_limits_beyond_the_default_citation_cap() {
        // The citation builder used to hard-cap at 8 regardless of the
        // requested limit, silently shrinking broad retrievals.
        let chunks = (0..10)
            .map(|index| {
                test_chunk(
                    &format!("manual_{index}"),
                    "Padel manual",
                    &format!("padel refund policy details number {index}"),
                )
            })
            .collect::<Vec<_>>();

        let analysis = analyze_eval_chunks(
            "padel refund policy",
            "ask",
            chunks,
            10,
            None,
            &HashMap::new(),
        );

        assert_eq!(analysis.citations.len(), 10);
        assert_eq!(analysis.evidence_set.selected.len(), 10);
    }

    #[test]
    fn approved_domain_policy_allows_subdomains() {
        let mut policy = default_source_policy("project");
        policy.web_access = "approved_domains".to_string();
        policy.allowed_domains = vec!["bls.gov".to_string()];

        assert!(domain_allowed_by_policy(
            "https://www.bls.gov/news.release/cpi.htm",
            &policy
        ));
        assert!(domain_allowed_by_policy(
            "https://download.bls.gov/pub/time.series/",
            &policy
        ));
        assert!(!domain_allowed_by_policy(
            "https://example.com/bls.gov",
            &policy
        ));
    }

    #[test]
    fn blocked_domain_policy_overrides_any_domain() {
        let mut policy = default_source_policy("project");
        policy.web_access = "any_domain".to_string();
        policy.blocked_domains = vec!["example.com".to_string()];

        assert!(!domain_allowed_by_policy(
            "https://research.example.com/report",
            &policy
        ));
        assert!(domain_allowed_by_policy(
            "https://federalreserve.gov/releases",
            &policy
        ));
    }

    /// Regression: with `PRAGMA foreign_keys = ON` (the production setting),
    /// `INSERT OR REPLACE` on a foreign-key parent deletes the old row first
    /// and fires child cascades. Re-saving a project must not wipe its
    /// gr_sources, and re-saving a source record must not wipe its chunks.
    #[test]
    fn resaving_project_and_source_preserves_gr_children() {
        let conn = Connection::open_in_memory().expect("open in-memory db");
        db::run_migrations(&conn).expect("migrations apply");
        conn.execute("PRAGMA foreign_keys = ON", [])
            .expect("enable foreign keys");
        insert_test_project(&conn);

        let source = create_source(
            "project",
            "pdf",
            "Report",
            "/tmp/project/report.pdf",
            "body",
        );
        save_source_record_conn(&conn, &source).expect("save source");
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO gr_chunks (
                id, project_id, source_id, chunk_index, title, locator, content,
                token_terms_json, created_at, updated_at
            ) VALUES (?, 'project', ?, 0, 'Report', '/tmp/project/report.pdf chunk 1', 'body', '[]', ?, ?)",
            rusqlite::params![format!("chunk_{}", source.id), source.id, now, now],
        )
        .expect("insert chunk");

        let project = crate::storage::projects::Project {
            id: "project".to_string(),
            name: "Project renamed".to_string(),
            working_directory: "/tmp/project".to_string(),
            additional_directories: Vec::new(),
            git_remote_url: None,
            pinned: true,
            sort_order: 3,
            collapsed: true,
            permission_level: "default".to_string(),
            project_type: "cody".to_string(),
            created_at: Utc::now(),
            last_activity_at: Utc::now(),
        };
        crate::storage::projects::save_project_conn(&conn, &project).expect("re-save project");
        assert_eq!(
            list_sources_conn(&conn, "project")
                .expect("list sources")
                .len(),
            1,
            "project re-save must not cascade-delete gr_sources"
        );

        save_source_record_conn(&conn, &source).expect("re-save source record");
        let chunk_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM gr_chunks WHERE source_id = ?",
                [&source.id],
                |row| row.get(0),
            )
            .expect("count chunks");
        assert_eq!(
            chunk_count, 1,
            "source record re-save must not cascade-delete gr_chunks"
        );
    }
}
