use super::gr_types::GrChunk;
use sha2::{Digest, Sha256};
#[cfg(test)]
use std::collections::HashMap;
use std::collections::HashSet;

pub(crate) fn stable_content_hash(content: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(content.as_bytes());
    format!("{:x}", hasher.finalize())
}

pub(crate) fn summarize(content: &str) -> String {
    compact(
        &content.split_whitespace().collect::<Vec<_>>().join(" "),
        220,
    )
}

pub(crate) fn compact(content: &str, limit: usize) -> String {
    let text = content.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.len() <= limit {
        return text;
    }
    format!(
        "{}...",
        text.chars()
            .take(limit.saturating_sub(3))
            .collect::<String>()
    )
}

/// Compact whitespace and truncate at a sentence boundary: whole sentences
/// while they fit `limit`, falling back to a word-boundary cut. Nothing is
/// appended — the result is a clean substring of the compacted content,
/// which passage-highlight matching depends on.
pub(crate) fn compact_sentences(content: &str, limit: usize) -> String {
    let text = content.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.len() <= limit {
        return text;
    }
    let mut sentence_end = 0usize;
    let mut last_space = 0usize;
    let mut safe_end = 0usize;
    for (index, ch) in text.char_indices() {
        let next = index + ch.len_utf8();
        if next > limit {
            break;
        }
        safe_end = next;
        if ch == ' ' {
            last_space = index;
        }
        if matches!(ch, '.' | '!' | '?') && text[next..].starts_with(' ') {
            sentence_end = next;
        }
    }
    let cut = if sentence_end > 0 {
        sentence_end
    } else if last_space > 0 {
        last_space
    } else {
        safe_end
    };
    text[..cut].trim_end().to_string()
}

#[derive(Debug, Clone)]
pub(crate) struct QueryProfile {
    pub(crate) exact_terms: Vec<String>,
    pub(crate) expanded_terms: Vec<String>,
    phrases: Vec<String>,
}

impl QueryProfile {
    pub(crate) fn new(query: &str) -> Self {
        let ordered_terms = ordered_base_tokens(query);
        Self {
            exact_terms: unique_sorted(ordered_terms.clone()),
            expanded_terms: tokenize(query),
            phrases: query_phrases(&ordered_terms),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.expanded_terms.is_empty()
    }
}

pub(crate) fn tokenize(value: &str) -> Vec<String> {
    let mut terms = HashSet::new();
    for token in ordered_base_tokens(value) {
        insert_with_aliases(&mut terms, &token);
    }

    let mut terms: Vec<String> = terms.into_iter().collect();
    terms.sort();
    terms
}

pub(crate) fn tokenize_exact(value: &str) -> Vec<String> {
    unique_sorted(ordered_base_tokens(value))
}

fn ordered_base_tokens(value: &str) -> Vec<String> {
    value
        .to_lowercase()
        .split(|ch: char| !ch.is_alphanumeric())
        .filter_map(normalize_token)
        .collect()
}

fn unique_sorted(tokens: Vec<String>) -> Vec<String> {
    let mut terms: Vec<String> = tokens
        .into_iter()
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    terms.sort();
    terms
}

fn query_phrases(terms: &[String]) -> Vec<String> {
    let mut phrases = Vec::new();
    for size in [3, 2] {
        if terms.len() < size {
            continue;
        }
        for window in terms.windows(size) {
            phrases.push(window.join(" "));
        }
    }
    phrases
}

pub(crate) fn score_text_exact(tokens: &[String], text: &str) -> f32 {
    let text_terms = tokenize_exact(text);
    score_terms(tokens, &text_terms)
}

pub(crate) fn score_terms(query_terms: &[String], text_terms: &[String]) -> f32 {
    if query_terms.is_empty() {
        return 1.0;
    }
    let text_set: HashSet<&str> = text_terms.iter().map(String::as_str).collect();
    let hits = query_terms
        .iter()
        .filter(|token| text_set.contains(token.as_str()))
        .count();
    hits as f32 / query_terms.len() as f32
}

pub(crate) fn lexical_chunk_score(query: &QueryProfile, chunk: &GrChunk) -> f32 {
    if query.is_empty() {
        return 1.0;
    }

    let searchable_text = format!("{} {}", chunk.title, chunk.content);
    let exact_terms = tokenize_exact(&searchable_text);
    let exact = score_terms(&query.exact_terms, &exact_terms);
    let expanded = score_terms(&query.expanded_terms, &chunk.token_terms);
    let title_exact = score_text_exact(&query.exact_terms, &chunk.title);
    let phrase = phrase_score(&query.phrases, &searchable_text);

    (exact * 0.45) + (expanded * 0.25) + (phrase * 0.20) + (title_exact * 0.10)
}

fn phrase_score(phrases: &[String], text: &str) -> f32 {
    if phrases.is_empty() {
        return 0.0;
    }
    let normalized_text = normalize_search_text(text);
    let hits = phrases
        .iter()
        .filter(|phrase| normalized_text.contains(phrase.as_str()))
        .count();
    hits as f32 / phrases.len() as f32
}

pub(crate) fn normalize_search_text(value: &str) -> String {
    ordered_base_tokens(value).join(" ")
}

#[cfg(test)]
pub(crate) fn select_ranked_chunks(scored: &mut [(GrChunk, f32)], limit: usize) -> Vec<GrChunk> {
    scored.sort_by(|(left_chunk, left_score), (right_chunk, right_score)| {
        right_score
            .partial_cmp(left_score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| left_chunk.updated_at.cmp(&right_chunk.updated_at).reverse())
    });

    let max_per_source = if limit <= 4 { 2 } else { 3 };
    let mut per_source: HashMap<String, usize> = HashMap::new();
    let mut selected = Vec::new();
    let mut deferred = Vec::new();

    for (chunk, _) in scored.iter() {
        let count = per_source.get(&chunk.source_id).copied().unwrap_or(0);
        if count < max_per_source {
            per_source.insert(chunk.source_id.clone(), count + 1);
            selected.push(chunk.clone());
        } else {
            deferred.push(chunk.clone());
        }

        if selected.len() == limit {
            return selected;
        }
    }

    for chunk in deferred {
        selected.push(chunk);
        if selected.len() == limit {
            break;
        }
    }

    selected
}

pub(crate) fn cosine_similarity(left: &[f32], right: &[f32]) -> f32 {
    if left.is_empty() || left.len() != right.len() {
        return 0.0;
    }

    let mut dot = 0.0_f64;
    let mut left_norm = 0.0_f64;
    let mut right_norm = 0.0_f64;
    for (left_value, right_value) in left.iter().zip(right.iter()) {
        let l = *left_value as f64;
        let r = *right_value as f64;
        dot += l * r;
        left_norm += l * l;
        right_norm += r * r;
    }

    if left_norm == 0.0 || right_norm == 0.0 {
        0.0
    } else {
        (dot / (left_norm.sqrt() * right_norm.sqrt())) as f32
    }
}

fn normalize_token(token: &str) -> Option<String> {
    if token.len() <= 2 {
        return None;
    }
    let mut normalized = token.to_string();
    if normalized.ends_with("ies") && normalized.len() > 4 {
        normalized.truncate(normalized.len() - 3);
        normalized.push('y');
    } else if normalized.ends_with('s') && normalized.len() > 4 {
        normalized.truncate(normalized.len() - 1);
    }
    Some(normalized)
}

fn insert_with_aliases(terms: &mut HashSet<String>, token: &str) {
    terms.insert(token.to_string());
    if let Some(group) = synonym_group(token) {
        for alias in group {
            terms.insert((*alias).to_string());
        }
    }
}

fn synonym_group(token: &str) -> Option<&'static [&'static str]> {
    const GROUPS: &[&[&str]] = &[
        &["football", "soccer"],
        &["client", "customer", "user", "buyer"],
        &["revenue", "sales", "turnover"],
        &["cost", "expense", "spend", "spending"],
        &["profit", "earnings", "income"],
        &["lawyer", "attorney", "counsel"],
        &["doctor", "physician", "clinician"],
        &["car", "automobile", "vehicle"],
        &["employee", "staff", "worker"],
        &["document", "file", "record"],
        &["summary", "overview", "recap"],
        &["retention", "renewal", "churn", "attrition"],
        &["risk", "threat", "exposure", "issue"],
        &["require", "required", "requires", "mandatory", "must"],
        &[
            "prohibit",
            "prohibits",
            "forbid",
            "forbidden",
            "blocked",
            "disallow",
        ],
    ];

    GROUPS.iter().copied().find(|group| group.contains(&token))
}

#[cfg(test)]
mod compact_tests {
    use super::compact_sentences;

    #[test]
    fn short_content_passes_through() {
        assert_eq!(
            compact_sentences("One short sentence.", 420),
            "One short sentence."
        );
    }

    #[test]
    fn truncates_at_the_last_sentence_that_fits() {
        let content = "First sentence here. Second sentence follows. Third one is cut.";
        let result = compact_sentences(content, 47);
        assert_eq!(result, "First sentence here. Second sentence follows.");
    }

    #[test]
    fn falls_back_to_a_word_boundary_without_sentence_ends() {
        let content = "word ".repeat(200);
        let result = compact_sentences(&content, 42);
        assert!(result.len() <= 42);
        assert!(
            !result.ends_with("wor"),
            "must not cut mid-word: {result:?}"
        );
        assert!(result.ends_with("word"));
    }

    #[test]
    fn result_is_a_clean_substring_of_the_compacted_content() {
        let content = "Sinner grew up in Sexten. He is fluent in German, Italian, and English. More follows here.";
        let compacted = content.split_whitespace().collect::<Vec<_>>().join(" ");
        let result = compact_sentences(content, 60);
        assert!(compacted.starts_with(&result));
        assert!(!result.ends_with("..."));
    }
}
