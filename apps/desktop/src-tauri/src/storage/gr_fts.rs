//! Single owner of the GR FTS5 schema.
//!
//! The virtual-table DDL, the "is FTS5 even compiled in" probe, and the
//! bm25 ranking weights are one design decision: they must agree on the
//! column list and its order. Both the migration path (db.rs) and the
//! runtime ensure/query path (gr.rs) import from here; neither
//! keeps a private copy.

/// DDL for the GR chunks FTS5 index. `IF NOT EXISTS` keeps it safe
/// to run from both the numbered migration and the runtime ensure path.
pub(crate) const GR_CHUNKS_FTS_SQL: &str = "CREATE VIRTUAL TABLE IF NOT EXISTS gr_chunks_fts
    USING fts5(
        chunk_id UNINDEXED,
        project_id UNINDEXED,
        source_id UNINDEXED,
        title,
        locator,
        content,
        tokenize = 'unicode61 remove_diacritics 2'
    )";

/// bm25 ranking expression for [`GR_CHUNKS_FTS_SQL`]. The weights are
/// positional over that DDL's column order (unindexed ids rank 1.0; title
/// 2.6, locator 1.2, content 1.0) — changing either means changing both,
/// which is why they live in the same file.
pub(crate) const BM25_RANK_SQL: &str = "bm25(gr_chunks_fts, 1.0, 1.0, 1.0, 2.6, 1.2, 1.0)";

/// True only when SQLite reports the FTS5 module itself is absent (a build
/// without the extension). Any other error — including a genuine DDL
/// mistake that happens to mention "fts5" — is a real failure and must
/// propagate, not degrade to "FTS unavailable".
pub(crate) fn is_missing_fts5_error(error: &dyn std::error::Error) -> bool {
    error
        .to_string()
        .to_ascii_lowercase()
        .contains("no such module: fts5")
}
