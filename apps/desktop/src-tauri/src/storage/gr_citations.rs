use super::gr_metadata::passage_metadata;
use super::gr_text::{compact_sentences, score_terms, tokenize};
use super::gr_types::{ConversationCitation, GrChunk};

const DEFAULT_CITATION_LIMIT: usize = 8;

pub(crate) fn chunks_to_citations(chunks: &[GrChunk], query: &str) -> Vec<ConversationCitation> {
    chunks_to_citations_limit(chunks, query, DEFAULT_CITATION_LIMIT)
}

pub(crate) fn chunks_to_citations_limit(
    chunks: &[GrChunk],
    query: &str,
    limit: usize,
) -> Vec<ConversationCitation> {
    let tokens = tokenize(query);
    chunks
        .iter()
        .take(limit)
        .map(|chunk| {
            let score = if tokens.is_empty() {
                0.0
            } else {
                score_terms(&tokens, &chunk.token_terms)
            };
            let mut anchor = citation_anchor_from_locator(&chunk.locator);
            if let Some(page) = chunk.anchor["pageNumber"].as_i64().filter(|page| *page > 0) {
                anchor.kind = Some("page".into());
                anchor.label = Some(format!("Page {page}"));
                anchor.page_number = Some(page);
            }
            ConversationCitation {
                passage_metadata: passage_metadata(chunk),
                id: format!("kc_{}_{}", chunk.source_id, chunk.chunk_index + 1),
                source_id: chunk.source_id.clone(),
                source_title: chunk.title.clone(),
                location: chunk.locator.clone(),
                anchor_kind: anchor.kind,
                anchor_label: anchor.label,
                page_number: anchor.page_number,
                slide_number: anchor.slide_number,
                timecode_start_seconds: anchor.timecode_start_seconds,
                timecode_end_seconds: anchor.timecode_end_seconds,
                bbox: chunk.bbox.or(anchor.bbox),
                passage_text: Some(chunk.content.clone()),
                // Sentence-boundary excerpt: the passage highlight marks this
                // text inside the chunk, so it must never cut mid-word or
                // carry an appended ellipsis.
                excerpt: compact_sentences(&chunk.content, 420),
                support_strength: if tokens.is_empty() {
                    "medium"
                } else if score >= 0.6 {
                    "strong"
                } else {
                    "medium"
                }
                .to_string(),
            }
        })
        .collect()
}

/// Actual extraction coordinates take precedence over guesses from filenames.
pub(crate) fn citation_page(chunk: &GrChunk) -> Option<i64> {
    chunk.anchor["pageNumber"]
        .as_i64()
        .filter(|page| *page > 0)
        .or_else(|| citation_anchor_from_locator(&chunk.locator).page_number)
}

#[derive(Debug, Clone, Default)]
struct CitationAnchor {
    kind: Option<String>,
    label: Option<String>,
    page_number: Option<i64>,
    slide_number: Option<i64>,
    timecode_start_seconds: Option<f32>,
    timecode_end_seconds: Option<f32>,
    bbox: Option<[f32; 4]>,
}

fn citation_anchor_from_locator(locator: &str) -> CitationAnchor {
    if let Some(page_number) = first_number_after_marker(locator, "page") {
        return CitationAnchor {
            kind: Some("page".to_string()),
            label: Some(format!("Page {page_number}")),
            page_number: Some(page_number),
            ..CitationAnchor::default()
        };
    }

    if let Some(slide_number) = first_number_after_marker(locator, "slide") {
        return CitationAnchor {
            kind: Some("slide".to_string()),
            label: Some(format!("Slide {slide_number}")),
            slide_number: Some(slide_number),
            ..CitationAnchor::default()
        };
    }

    if let Some((start, end, label)) = first_timecode_range(locator) {
        return CitationAnchor {
            kind: Some("timecode".to_string()),
            label: Some(label),
            timecode_start_seconds: Some(start),
            timecode_end_seconds: end,
            ..CitationAnchor::default()
        };
    }

    CitationAnchor {
        kind: Some("chunk".to_string()),
        label: locator
            .split_whitespace()
            .rev()
            .find(|part| part.chars().any(|ch| ch.is_ascii_digit()))
            .map(|part| {
                format!(
                    "Chunk {}",
                    part.trim_matches(|ch: char| !ch.is_ascii_alphanumeric())
                )
            }),
        ..CitationAnchor::default()
    }
}

pub(crate) fn first_number_after_marker(value: &str, marker: &str) -> Option<i64> {
    number_after_marker(value, marker, NumberMatch::First)
}

pub(crate) fn last_number_after_marker(value: &str, marker: &str) -> Option<i64> {
    number_after_marker(value, marker, NumberMatch::Last)
}

#[derive(Debug, Clone, Copy)]
enum NumberMatch {
    First,
    Last,
}

fn number_after_marker(value: &str, marker: &str, which: NumberMatch) -> Option<i64> {
    let pattern = format!(
        r"(?i)(?:^|[^[:alnum:]]){}\s*(?:[:#-]\s*)?(\d+)",
        regex::escape(marker)
    );
    let re = regex::Regex::new(&pattern).ok()?;
    let captures = re.captures_iter(value).collect::<Vec<_>>();
    let capture = match which {
        NumberMatch::First => captures.first(),
        NumberMatch::Last => captures.last(),
    }?;
    capture
        .get(1)
        .and_then(|value| value.as_str().parse::<i64>().ok())
}

pub(crate) fn first_timecode_range(value: &str) -> Option<(f32, Option<f32>, String)> {
    let re = regex::Regex::new(r"(?P<start>\b\d{1,2}:\d{2}(?::\d{2})?\b)(?:\s*[-–]\s*(?P<end>\b\d{1,2}:\d{2}(?::\d{2})?\b))?").ok()?;
    let caps = re.captures(value)?;
    timecode_from_captures(&caps)
}

pub(crate) fn last_timecode_range(value: &str) -> Option<(f32, Option<f32>, String)> {
    let re = regex::Regex::new(r"(?P<start>\b\d{1,2}:\d{2}(?::\d{2})?\b)(?:\s*[-–]\s*(?P<end>\b\d{1,2}:\d{2}(?::\d{2})?\b))?").ok()?;
    let caps = re.captures_iter(value).last()?;
    timecode_from_captures(&caps)
}

fn timecode_from_captures(caps: &regex::Captures<'_>) -> Option<(f32, Option<f32>, String)> {
    let start_label = caps.name("start")?.as_str();
    let start = parse_timecode_seconds(start_label)?;
    let end = caps
        .name("end")
        .and_then(|value| parse_timecode_seconds(value.as_str()));
    let label = if let Some(end_label) = caps.name("end") {
        format!("{start_label}-{end_label}", end_label = end_label.as_str())
    } else {
        start_label.to_string()
    };
    Some((start, end, label))
}

fn parse_timecode_seconds(value: &str) -> Option<f32> {
    let parts = value
        .split(':')
        .map(|part| part.parse::<f32>().ok())
        .collect::<Option<Vec<_>>>()?;
    match parts.as_slice() {
        [minutes, seconds] => Some((minutes * 60.0) + seconds),
        [hours, minutes, seconds] => Some((hours * 3600.0) + (minutes * 60.0) + seconds),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_page_overrides_page_number_in_the_file_name() {
        let chunk = GrChunk {
            locator: "/tmp/page99-report.pdf page 2 chunk 1".into(),
            anchor: serde_json::json!({"pageNumber":2}),
            ..Default::default()
        };
        let citations = chunks_to_citations(&[chunk], "report");
        assert_eq!(citations[0].page_number, Some(2));
        assert_eq!(citations[0].anchor_label.as_deref(), Some("Page 2"));
    }

    #[test]
    fn marker_numbers_ignore_embedded_words() {
        assert_eq!(
            first_number_after_marker("homepage 9 chunk 2", "page"),
            None
        );
        assert_eq!(
            first_number_after_marker("deck.pdf [page-9] chunk 2", "page"),
            Some(9)
        );
        assert_eq!(
            last_number_after_marker("[page 3] section [page 4] details", "page"),
            Some(4)
        );
    }

    #[test]
    fn last_timecode_range_keeps_most_recent_anchor() {
        let range =
            last_timecode_range("[00:01:00] intro [00:02:10-00:02:20] answer").expect("timecode");

        assert_eq!(range.0, 130.0);
        assert_eq!(range.1, Some(140.0));
        assert_eq!(range.2, "00:02:10-00:02:20");
    }

    #[test]
    fn chunk_bbox_flows_into_citation_anchor() {
        let now = chrono::Utc::now();
        let chunks = vec![GrChunk {
            id: "chunk".to_string(),
            project_id: "project".to_string(),
            source_id: "source".to_string(),
            chunk_index: 0,
            title: "Report".to_string(),
            locator: "report.pdf page 2 chunk 1".to_string(),
            content: "Evidence with spatial provenance.".to_string(),
            bbox: Some([10.0, 20.0, 30.0, 40.0]),
            parent_chunk_id: None,
            chunk_kind: "atomic".to_string(),
            token_count: 4,
            char_start: None,
            char_end: None,
            anchor: serde_json::json!({ "pageNumber": 2, "bbox": [10.0, 20.0, 30.0, 40.0] }),
            heading_path: Vec::new(),
            source_version_hash: None,
            extraction_confidence: None,
            token_terms: tokenize("Evidence with spatial provenance."),
            created_at: now,
            updated_at: now,
        }];

        let citations = chunks_to_citations(&chunks, "spatial provenance");

        assert_eq!(citations[0].page_number, Some(2));
        assert_eq!(citations[0].bbox, Some([10.0, 20.0, 30.0, 40.0]));
        assert_eq!(
            citations[0].passage_text.as_deref(),
            Some("Evidence with spatial provenance.")
        );
    }
}
