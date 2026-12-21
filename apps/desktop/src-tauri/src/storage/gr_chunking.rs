use chrono::Utc;
use serde_json::json;

use super::gr_citations::{
    first_number_after_marker, first_timecode_range, last_number_after_marker, last_timecode_range,
};
use super::gr_text::{stable_content_hash, tokenize};
use super::gr_types::{GrChunk, GrSource};

const CHUNK_TARGET_WORDS: usize = 220;
const CHUNK_OVERLAP_WORDS: usize = 40;

pub(crate) fn chunk_source(source: &GrSource) -> Vec<GrChunk> {
    let words: Vec<&str> = source.content.split_whitespace().collect();
    if words.is_empty() {
        return Vec::new();
    }

    // Retain source whitespace: flattening destroys table/metadata line scope.
    // Word windows and overlap remain unchanged; spans are UTF-8 byte indices.
    let mut cursor = 0;
    let spans = words
        .iter()
        .map(|word| {
            let rest = &source.content[cursor..];
            cursor += rest.len() - rest.trim_start().len();
            let start = cursor;
            cursor += word.len();
            (start, cursor)
        })
        .collect::<Vec<_>>();

    let now = Utc::now();
    let source_version_hash = source
        .metadata
        .as_ref()
        .map(|metadata| metadata.content_hash.clone())
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| stable_content_hash(&source.content));
    let mut chunks = Vec::new();
    let mut start = 0;
    let step = CHUNK_TARGET_WORDS
        .saturating_sub(CHUNK_OVERLAP_WORDS)
        .max(1);

    while start < words.len() {
        let end = (start + CHUNK_TARGET_WORDS).min(words.len());
        let byte_start = spans[start].0;
        let byte_end = spans[end - 1].1;
        let content = source.content[byte_start..byte_end].to_string();
        let starts_mid_line = source.content[..byte_start]
            .rsplit('\n')
            .next()
            .is_some_and(|s| !s.trim().is_empty());
        let ends_mid_line = source.content[byte_end..]
            .split('\n')
            .next()
            .is_some_and(|s| !s.trim().is_empty());
        let context_start = start.saturating_sub(CHUNK_TARGET_WORDS * 3);
        let locator_context = words[context_start..end].join(" ");
        let index = chunks.len() as i64;
        let locator = infer_locator_for_chunk(
            &source.locator,
            &source.source_type,
            index,
            &content,
            &locator_context,
        );
        let token_count = content.split_whitespace().count() as i64;
        chunks.push(GrChunk {
            id: format!("kchunk_{}_{}", source.id, index),
            project_id: source.project_id.clone(),
            source_id: source.id.clone(),
            chunk_index: index,
            title: source.title.clone(),
            locator,
            bbox: None,
            parent_chunk_id: None,
            chunk_kind: "atomic".to_string(),
            token_count,
            char_start: None,
            char_end: None,
            anchor: json!({ "locator": source.locator, "startsMidLine": starts_mid_line, "endsMidLine": ends_mid_line }),
            heading_path: Vec::new(),
            source_version_hash: Some(source_version_hash.clone()),
            extraction_confidence: None,
            token_terms: tokenize(&format!("{} {}", source.title, content)),
            content,
            created_at: now,
            updated_at: now,
        });

        if end == words.len() {
            break;
        }
        start += step;
    }

    chunks
}

fn source_carries_timecodes(source_type: &str) -> bool {
    matches!(source_type, "audio" | "video" | "youtube" | "media")
}

/// A content timecode anchors a chunk only when it looks like transcript
/// structure: an explicit range, or any timecode on a media source. A bare
/// clock time in prose is not an anchor — trusting it turned Wikipedia's
/// "matches continue until 23:00 BST" into a `timecode 23:00` locator on
/// every following chunk.
fn content_timecode_anchor(source_type: &str, text: &str, first: bool) -> Option<String> {
    let (_start, end, label) = if first {
        first_timecode_range(text)?
    } else {
        last_timecode_range(text)?
    };
    if end.is_some() || source_carries_timecodes(source_type) {
        Some(label)
    } else {
        None
    }
}

fn infer_locator_for_chunk(
    source_locator: &str,
    source_type: &str,
    index: i64,
    content: &str,
    locator_context: &str,
) -> String {
    if let Some(page_number) = first_number_after_marker(content, "page") {
        return format!("{source_locator} page {page_number} chunk {}", index + 1);
    }
    if let Some(slide_number) = first_number_after_marker(content, "slide") {
        return format!("{source_locator} slide {slide_number} chunk {}", index + 1);
    }
    if let Some(label) = content_timecode_anchor(source_type, content, true) {
        return format!("{source_locator} timecode {label} chunk {}", index + 1);
    }
    if let Some(page_number) = last_number_after_marker(locator_context, "page") {
        return format!("{source_locator} page {page_number} chunk {}", index + 1);
    }
    if let Some(slide_number) = last_number_after_marker(locator_context, "slide") {
        return format!("{source_locator} slide {slide_number} chunk {}", index + 1);
    }
    if let Some(label) = content_timecode_anchor(source_type, locator_context, false) {
        return format!("{source_locator} timecode {label} chunk {}", index + 1);
    }
    format!("{source_locator} chunk {}", index + 1)
}

#[cfg(test)]
mod tests {
    use chrono::Utc;

    use super::*;

    fn source_with_content(content: String) -> GrSource {
        let now = Utc::now();
        GrSource {
            id: "source".to_string(),
            project_id: "project".to_string(),
            source_type: "pdf".to_string(),
            title: "Source".to_string(),
            locator: "file:///source.pdf".to_string(),
            content,
            summary: String::new(),
            status: "indexed".to_string(),
            metadata: None,
            created_at: now,
            updated_at: now,
        }
    }

    #[test]
    fn carries_page_slide_and_timecode_context_into_following_chunks() {
        let filler = (0..260)
            .map(|index| format!("supportingword{index}"))
            .collect::<Vec<_>>()
            .join(" ");
        let source =
            source_with_content(format!("[page 12] [slide 7] [00:02:10-00:02:20] {filler}"));

        let chunks = chunk_source(&source);

        assert!(chunks.len() > 1);
        assert!(chunks[1].locator.contains("page 12"));
        assert!(infer_locator_for_chunk(
            "deck.pptx",
            "doc",
            1,
            "continued discussion without a slide marker",
            "[slide 7] section context continued discussion without a slide marker"
        )
        .contains("slide 7"));
        assert!(infer_locator_for_chunk(
            "video.mp4",
            "video",
            1,
            "continued discussion without a timestamp",
            "[00:02:10-00:02:20] section context continued discussion"
        )
        .contains("timecode 00:02:10-00:02:20"));
    }

    #[test]
    fn bare_clock_times_in_prose_never_become_timecode_anchors() {
        // The Wimbledon regression: "23:00 BST" is a curfew, not a
        // transcript marker.
        let locator = infer_locator_for_chunk(
            "https://en.wikipedia.org/wiki/Wimbledon_Championships",
            "web",
            4,
            "matches continuing until 23:00 BST under floodlighting since 2009",
            "night-time curfew with matches continuing until 23:00 BST",
        );
        assert_eq!(
            locator,
            "https://en.wikipedia.org/wiki/Wimbledon_Championships chunk 5"
        );

        // Explicit ranges still anchor prose sources (transcripts saved as
        // documents), and media sources keep single-timestamp anchors.
        assert!(infer_locator_for_chunk(
            "file:///transcript.pdf",
            "pdf",
            0,
            "[00:02:10-00:02:20] the quarterly numbers were discussed",
            "",
        )
        .contains("timecode 00:02:10-00:02:20"));
        assert!(infer_locator_for_chunk(
            "meeting.mp3",
            "audio",
            0,
            "[00:15:00] opening remarks",
            "",
        )
        .contains("timecode 00:15:00"));
    }
}
