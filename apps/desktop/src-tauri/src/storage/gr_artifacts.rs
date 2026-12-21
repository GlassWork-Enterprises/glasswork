use super::gr_text::compact;
use super::gr_types::{ConversationCitation, GrAnalysis};
use serde_json::json;

pub(crate) fn research_artifact_body(
    title: &str,
    artifact_type: &str,
    analysis: &GrAnalysis,
) -> String {
    if analysis.unsupported {
        return format!("# {}\n\nNot found in sources.", title);
    }

    let answer = display_answer_citations(&analysis.answer, analysis);
    let citations = analysis
        .citations
        .iter()
        .enumerate()
        .map(|(index, citation)| {
            let anchor = citation
                .anchor_label
                .as_deref()
                .unwrap_or(citation.location.as_str());
            format!(
                "- [{}] {} ({}) - {}",
                index + 1,
                citation.source_title,
                anchor,
                citation.excerpt
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let contradictions = if analysis.contradictions.is_empty() {
        "- None detected in retrieved evidence.".to_string()
    } else {
        analysis
            .contradictions
            .iter()
            .map(|item| {
                format!(
                    "- {}: {} [{}] vs {} [{}]",
                    item.topic,
                    item.source_a_title,
                    citation_label_for_id(&item.citation_a_id, analysis),
                    item.source_b_title,
                    citation_label_for_id(&item.citation_b_id, analysis)
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    match artifact_type {
        "briefing" => format!(
            "# {}\n\n## Executive Briefing\n{}\n\n## Key Evidence\n{}\n\n## Contradictions\n{}\n\n## Open Questions\n- What would change this conclusion?\n- Which source should be checked next?",
            title, answer, citations, contradictions
        ),
        "audio_briefing" => format!(
            "# {}\n\n## Audio Briefing Script\n\n### Cold Open\nHere is the grounded version of the answer: {}\n\n### Host Notes\n- Keep every factual statement tied to the evidence below.\n- Pause after disputed claims and name the contradiction.\n- Say \"not found in the sources\" when a point lacks support.\n\n### Cited Talking Points\n{}\n\n### Contradiction Segment\n{}\n\n### Closing\nThe reliable takeaway is limited to the cited sources above.",
            title, answer, citations, contradictions
        ),
        "video_briefing" => format!(
            "# {}\n\n## Video Briefing Outline\n\n### Scene 1 - Thesis\n{}\n\n### Scene 2 - Evidence Board\n{}\n\n### Scene 3 - Contradiction Review\n{}\n\n### Scene 4 - Decision Notes\n- Highlight unsupported claims separately.\n- Keep source titles and anchors visible on every evidence slide.\n- End with open questions and next sources to inspect.",
            title, answer, citations, contradictions
        ),
        "study_guide" => format!(
            "# {}\n\n## Overview\n{}\n\n## Key Concepts\n{}\n\n## Practice Questions\n{}\n\n## Evidence\n{}",
            title,
            answer,
            analysis.citations.iter().take(6).map(|c| format!("- {}", compact(&c.excerpt, 140))).collect::<Vec<_>>().join("\n"),
            analysis.citations.iter().take(5).enumerate().map(|(idx, c)| format!("{}. Explain the significance of {}. [{}]", idx + 1, compact(&c.excerpt, 80), idx + 1)).collect::<Vec<_>>().join("\n"),
            citations
        ),
        "faq" => format!(
            "# {}\n\n## FAQ\n{}\n\n## Evidence\n{}",
            title,
            analysis.citations.iter().take(6).enumerate().map(|(idx, c)| {
                format!("### Q{}: What does {} show?\nA: {} [{}]", idx + 1, c.source_title, compact(&c.excerpt, 220), idx + 1)
            }).collect::<Vec<_>>().join("\n\n"),
            citations
        ),
        "timeline" => format!(
            "# {}\n\n## Evidence Timeline\n{}\n\n## Citations\n{}",
            title,
            analysis.citations.iter().take(10).enumerate().map(|(idx, c)| {
                format!("{}. {} - {} [{}]", idx + 1, date_hint(&c.excerpt), compact(&c.excerpt, 220), idx + 1)
            }).collect::<Vec<_>>().join("\n"),
            citations
        ),
        "deck" => format!(
            "# {}\n\n## Cited Slide Deck\n\n{}\n\n## Slide Plan\n{}\n\n## Source Footnotes\n{}",
            title,
            answer,
            analysis.citations.iter().take(8).enumerate().map(|(idx, c)| {
                format!("{}. **Slide {}:** {} [{}]\n   Speaker note: cite {} at {}.", idx + 1, idx + 1, compact(&c.excerpt, 150), idx + 1, c.source_title, c.anchor_label.as_deref().unwrap_or(c.location.as_str()))
            }).collect::<Vec<_>>().join("\n"),
            citations
        ),
        "data_table" => format!(
            "# {}\n\n## Grounded Data Table\n\n| Source title | Citation | Anchor | Evidence | Confidence |\n| --- | --- | --- | --- | --- |\n{}",
            title,
            analysis.citations.iter().take(12).enumerate().map(|(idx, c)| {
                format!(
                    "| {} | {} | {} | {} | {} |",
                    table_cell(&c.source_title),
                    table_cell(&format!("[{}]", idx + 1)),
                    table_cell(c.anchor_label.as_deref().unwrap_or(c.location.as_str())),
                    table_cell(&compact(&c.excerpt, 180)),
                    table_cell(&c.support_strength)
                )
            }).collect::<Vec<_>>().join("\n")
        ),
        "infographic" => format!(
            "# {}\n\n## Infographic Brief\n\n### Headline\n{}\n\n### Cited Fact Blocks\n{}\n\n### Layout Notes\n- Use a single-page poster hierarchy: headline, 3-5 evidence blocks, contradiction callout, and footnoted source strip.\n- Keep numbered citations visible beside each fact.\n- Separate unsupported or contradictory claims from the main visual argument.\n\n### Footnotes\n{}",
            title,
            compact(&answer, 180),
            analysis.citations.iter().take(5).enumerate().map(|(idx, c)| {
                format!("{}. {} [{}]", idx + 1, compact(&c.excerpt, 160), idx + 1)
            }).collect::<Vec<_>>().join("\n"),
            citations
        ),
        "mind_map" => format!(
            "# {}\n\n## Mind Map\n\n- {}\n{}\n\n## Citations\n{}\n\n{}",
            title,
            compact(&answer, 120),
            analysis.citations.iter().take(8).enumerate().map(|(idx, c)| format!("  - {} [{}]", compact(&c.excerpt, 100), idx + 1)).collect::<Vec<_>>().join("\n"),
            citations,
            mind_map_study_fence(title, analysis)
        ),
        "flashcards" => format!(
            "# {}\n\n## Flashcards\n{}\n\n## Citations\n{}\n\n{}",
            title,
            analysis.citations.iter().take(12).enumerate().map(|(idx, c)| {
                format!("{}. **Q:** What does {} establish?\n   **A:** {} [{}]", idx + 1, c.source_title, compact(&c.excerpt, 180), idx + 1)
            }).collect::<Vec<_>>().join("\n"),
            citations,
            flashcards_study_fence(title, analysis)
        ),
        _ => format!(
            "# {}\n\n## Answer\n{}\n\n## Citations\n{}\n\n## Contradictions\n{}",
            title, answer, citations, contradictions
        ),
    }
}

// Structured study artifacts (flashcards, mind maps) end with exactly one
// ```glasswork:study fence — the same contract the agent prompt templates
// instruct (grRunService.ts) and parseStudyArtifact (studyArtifacts.ts)
// consumes. The human-readable markdown stays above the fence, so a frontend
// that fails to parse the fence still shows a useful document artifact.

fn flashcards_study_fence(title: &str, analysis: &GrAnalysis) -> String {
    let cited: Vec<&ConversationCitation> = analysis.citations.iter().take(12).collect();
    let cards = cited
        .iter()
        .enumerate()
        .map(|(index, citation)| {
            json!({
                "front": format!("What does {} establish?", citation.source_title),
                "back": format!("{} [{}]", compact(&citation.excerpt, 180), index + 1),
                "citations": [index + 1],
            })
        })
        .collect::<Vec<_>>();
    study_fence(json!({
        "kind": "flashcards",
        "title": title,
        "cards": cards,
        "sources": study_sources(&cited),
    }))
}

fn mind_map_study_fence(title: &str, analysis: &GrAnalysis) -> String {
    let cited: Vec<&ConversationCitation> = analysis.citations.iter().take(8).collect();
    let mut nodes = vec![json!({ "id": "root", "label": title })];
    let mut edges = Vec::new();
    for (index, citation) in cited.iter().enumerate() {
        let id = format!("fact-{}", index + 1);
        nodes.push(json!({
            "id": id,
            "label": format!("{} [{}]", compact(&citation.excerpt, 100), index + 1),
            "citations": [index + 1],
        }));
        edges.push(json!({ "from": "root", "to": id }));
    }
    study_fence(json!({
        "kind": "mind_map",
        "title": title,
        "rootId": "root",
        "nodes": nodes,
        "edges": edges,
        "sources": study_sources(&cited),
    }))
}

fn study_sources(citations: &[&ConversationCitation]) -> Vec<serde_json::Value> {
    citations
        .iter()
        .enumerate()
        .map(|(index, citation)| {
            json!({
                "marker": index + 1,
                "title": citation.source_title,
                "anchor": citation
                    .anchor_label
                    .as_deref()
                    .unwrap_or(citation.location.as_str()),
            })
        })
        .collect()
}

fn study_fence(payload: serde_json::Value) -> String {
    format!("```glasswork:study\n{}\n```", payload)
}

fn citation_label_for_id(citation_id: &str, analysis: &GrAnalysis) -> String {
    analysis
        .citations
        .iter()
        .position(|citation| citation.id == citation_id)
        .map(|index| format!("[{}]", index + 1))
        .unwrap_or_else(|| "[source]".to_string())
}

fn display_answer_citations(answer: &str, analysis: &GrAnalysis) -> String {
    let mut out = answer.to_string();
    for (index, citation) in analysis.citations.iter().enumerate() {
        out = out.replace(&format!("[{}]", citation.id), &format!("[{}]", index + 1));
        out = out.replace(&citation.id, &format!("[{}]", index + 1));
    }
    strip_raw_citation_ids(&out)
}

fn strip_raw_citation_ids(value: &str) -> String {
    let bracketed =
        regex::Regex::new(r"\[\s*kc_[A-Za-z0-9_-]+(?:\s*[,;]\s*kc_[A-Za-z0-9_-]+)*\s*\]")
            .expect("valid raw citation regex");
    let bare = regex::Regex::new(r"\bkc_[A-Za-z0-9_-]+\b").expect("valid raw citation regex");
    let stripped = bracketed.replace_all(value, "");
    bare.replace_all(&stripped, "").to_string()
}

fn date_hint(text: &str) -> String {
    text.split_whitespace()
        .find(|word| {
            let trimmed = word.trim_matches(|ch: char| !ch.is_ascii_alphanumeric());
            trimmed.len() == 4 && trimmed.chars().all(|ch| ch.is_ascii_digit())
        })
        .map(|word| {
            word.trim_matches(|ch: char| !ch.is_ascii_alphanumeric())
                .to_string()
        })
        .unwrap_or_else(|| "Undated evidence".to_string())
}

fn table_cell(text: &str) -> String {
    text.replace('|', "\\|").replace('\n', " ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_citation(index: usize) -> ConversationCitation {
        ConversationCitation {
            id: format!("kc_{}", index),
            source_id: format!("source-{}", index),
            source_title: format!("Source {}", index),
            location: format!("report.pdf page {}", index),
            anchor_label: Some(format!("Page {}", index)),
            excerpt: format!("Grounded fact number {} from the sources.", index),
            support_strength: "strong".to_string(),
            ..ConversationCitation::default()
        }
    }

    fn test_analysis(citation_count: usize) -> GrAnalysis {
        GrAnalysis {
            answer: "The sources support a grounded summary.".to_string(),
            citations: (1..=citation_count).map(test_citation).collect(),
            ..GrAnalysis::default()
        }
    }

    fn fence_payloads(body: &str) -> Vec<serde_json::Value> {
        let tag = "```glasswork:study\n";
        body.match_indices(tag)
            .map(|(start, _)| {
                let rest = &body[start + tag.len()..];
                let end = rest.find("```").expect("study fence is closed");
                serde_json::from_str(&rest[..end]).expect("study fence JSON parses")
            })
            .collect()
    }

    #[test]
    fn flashcards_fallback_emits_exactly_one_study_fence() {
        let body = research_artifact_body("Deck", "flashcards", &test_analysis(3));

        let payloads = fence_payloads(&body);
        assert_eq!(payloads.len(), 1);
        let payload = &payloads[0];
        assert_eq!(payload["kind"], "flashcards");
        assert_eq!(payload["title"], "Deck");

        let cards = payload["cards"].as_array().expect("cards array");
        assert_eq!(cards.len(), 3);
        for (index, card) in cards.iter().enumerate() {
            let marker = format!("[{}]", index + 1);
            let back = card["back"].as_str().expect("card back");
            assert!(back.contains(&marker), "back {:?} lacks {}", back, marker);
            assert_eq!(card["citations"], json!([index + 1]));
        }

        let sources = payload["sources"].as_array().expect("sources legend");
        assert_eq!(sources.len(), 3);
        assert_eq!(sources[0]["marker"], 1);
        assert_eq!(sources[0]["title"], "Source 1");
        assert_eq!(sources[0]["anchor"], "Page 1");
    }

    #[test]
    fn mind_map_fallback_emits_exactly_one_study_fence() {
        let body = research_artifact_body("Map", "mind_map", &test_analysis(2));

        let payloads = fence_payloads(&body);
        assert_eq!(payloads.len(), 1);
        let payload = &payloads[0];
        assert_eq!(payload["kind"], "mind_map");
        assert_eq!(payload["rootId"], "root");

        let nodes = payload["nodes"].as_array().expect("nodes array");
        assert_eq!(nodes.len(), 3);
        assert_eq!(nodes[0]["id"], "root");
        assert_eq!(nodes[0]["label"], "Map");
        for (index, node) in nodes.iter().skip(1).enumerate() {
            let marker = format!("[{}]", index + 1);
            let label = node["label"].as_str().expect("node label");
            assert!(
                label.contains(&marker),
                "label {:?} lacks {}",
                label,
                marker
            );
            assert_eq!(node["citations"], json!([index + 1]));
        }

        let edges = payload["edges"].as_array().expect("edges array");
        assert_eq!(edges.len(), 2);
        for (index, edge) in edges.iter().enumerate() {
            assert_eq!(edge["from"], "root");
            assert_eq!(edge["to"], format!("fact-{}", index + 1));
        }

        assert_eq!(payload["sources"].as_array().expect("sources").len(), 2);
    }

    #[test]
    fn study_fence_follows_the_human_readable_markdown() {
        for artifact_type in ["flashcards", "mind_map"] {
            let body = research_artifact_body("Study set", artifact_type, &test_analysis(2));
            let heading = body.find("# Study set").expect("markdown heading");
            let citations = body.find("## Citations").expect("citations section");
            let fence = body.find("```glasswork:study").expect("study fence");
            assert!(heading < citations && citations < fence);
            assert!(body.trim_end().ends_with("```"));
        }
    }

    #[test]
    fn non_study_artifacts_emit_no_fence() {
        let analysis = test_analysis(2);
        for artifact_type in ["briefing", "study_guide", "faq", "timeline", "memo"] {
            let body = research_artifact_body("Memo", artifact_type, &analysis);
            assert!(!body.contains("glasswork:study"), "{}", artifact_type);
        }
    }

    #[test]
    fn unsupported_analysis_emits_no_fence() {
        let analysis = GrAnalysis {
            unsupported: true,
            ..test_analysis(2)
        };
        let body = research_artifact_body("Deck", "flashcards", &analysis);
        assert!(!body.contains("glasswork:study"));
        assert!(body.contains("Not found in sources."));
    }
}
