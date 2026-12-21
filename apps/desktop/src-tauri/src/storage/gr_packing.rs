//! Evidence packing shared by the Grounded Research panel prompt builder
//! (`gr/answer.rs`) and the agent `query_gr_book` tool
//! (`agent/gr_book_tools.rs`). Pure functions over citation data: no
//! tauri, no LLM, no database access, so both paths pack identically and
//! the logic stays unit-testable against fixed inputs.

use super::gr_types::ConversationCitation;

/// Context window at which packs switch to stitched text plus the
/// critical-evidence recap.
const LONG_CONTEXT_TOKENS: usize = 100_000;
/// Stitched/packed text cap for long-context packs, in chars.
const PACKED_TEXT_CHAR_LIMIT: usize = 1_600;
/// Excerpt cap for small-context packs, in chars.
const EXCERPT_CHAR_LIMIT: usize = 520;

#[derive(Debug, Clone)]
pub struct GrModelCapabilities {
    pub context_window_tokens: usize,
    pub answer_token_budget: usize,
    pub json_reliable: bool,
    pub citation_reliable: bool,
    pub locality: &'static str,
}

pub fn capabilities_for(provider_type: &str, model: &str) -> GrModelCapabilities {
    let model = model.to_ascii_lowercase();
    let provider_type = provider_type.to_ascii_lowercase();
    let context_window_tokens =
        if crate::llm::is_managed_provider(&provider_type) && model.starts_with("glassrouter/") {
            200_000
        // Narrower windows inside a family whose broad rule below would
        // otherwise claim more. Overshooting is the one direction that breaks
        // a run: the provider rejects the oversized request mid-answer.
        } else if model.contains("qwen3.8-flash") || model.contains("mistral-large-4") {
            262_144
        } else if model.contains("gemini")
            || model.contains("1m")
            || model.contains("gpt-5.6")
            || model.contains("glm-5")
            || model.contains("qwen3.7")
            || model.contains("qwen3.8")
            || model.contains("deepseek-v4")
            || model.contains("deepseek-flash")
            || model.contains("gpt-6-astra")
            || model.contains("minimax-m3")
            || model.contains("muse-spark")
            || model.contains("kimi-k3")
            || model.contains("nemotron-3-super")
            || model.contains("nemotron-3-ultra")
            || model.contains("nemotron-3.5")
            || model.contains("claude-opus-5")
            || model.contains("claude-sonnet-5")
            || model.contains("claude-fable-5")
        {
            1_000_000
        } else if model.contains("grok-4.5") || model.contains("grok-4.6") {
            500_000
        } else if model.contains("claude") || model.contains("sonnet") || model.contains("opus") {
            200_000
        } else if model.contains("gpt-5") || model.contains("gpt-4.1") || model.contains("glm-5") {
            128_000
        } else if provider_type == "ollama" {
            16_000
        } else {
            32_000
        };
    GrModelCapabilities {
        context_window_tokens,
        answer_token_budget: if context_window_tokens >= LONG_CONTEXT_TOKENS {
            2_400
        } else {
            1_200
        },
        json_reliable: provider_type != "ollama",
        citation_reliable: true,
        locality: if provider_type == "ollama" {
            "local"
        } else {
            "cloud"
        },
    }
}

pub fn evidence_budget_tokens(mode: &str, context_window_tokens: usize) -> usize {
    let base = if context_window_tokens >= 1_000_000 {
        80_000
    } else if context_window_tokens >= 100_000 {
        24_000
    } else if context_window_tokens >= 32_000 {
        8_000
    } else {
        3_500
    };
    if mode == "deep_research" || mode == "analyze" {
        (base as f32 * 1.35) as usize
    } else {
        base
    }
}

/// Adaptive default for how many passages retrieval should return: small
/// windows keep prompts lean; long-context models can afford breadth.
pub fn default_result_count(context_window_tokens: usize) -> usize {
    if context_window_tokens >= 200_000 {
        12
    } else if context_window_tokens >= 32_000 {
        8
    } else {
        5
    }
}

/// One packable evidence entry: the citation plus the optional stitched
/// neighbour text carried by `GrEvidenceItem.packed_text`.
#[derive(Debug, Clone, Copy)]
pub struct PackableEvidence<'a> {
    pub citation: &'a ConversationCitation,
    pub packed_text: Option<&'a str>,
    /// Display number rendered as `[number]`. Positional (`index + 1`) for
    /// one-shot panel packs; the run-stable registry number for agent
    /// GR book packs, where it must not change between queries.
    pub number: usize,
}

/// Per-block header chrome. Budget, text choice, and recap are shared;
/// only the header differs between the two callers.
#[derive(Debug, Clone, Copy)]
pub enum EvidenceHeader {
    /// Panel prompt blocks: Source/Anchor/Support metadata plus the excerpt.
    Detailed,
    /// Agent GR book blocks: "[i] title — location" then the passage. The
    /// grounding ledger and study artifacts depend on this exact header.
    Compact,
}

#[derive(Debug, Clone)]
pub struct ContextPack {
    pub evidence: String,
    pub included_citation_labels: Vec<String>,
    pub omitted_reasons: Vec<String>,
    pub estimated_tokens: usize,
}

pub fn pack_evidence(
    query: &str,
    mode: &str,
    items: &[PackableEvidence<'_>],
    context_window_tokens: usize,
    header: EvidenceHeader,
) -> ContextPack {
    let evidence_budget = evidence_budget_tokens(mode, context_window_tokens);
    let long_context = context_window_tokens >= LONG_CONTEXT_TOKENS;
    let mut included = Vec::new();
    let mut omitted = Vec::new();
    let mut estimated = 0usize;
    let mut evidence_blocks = Vec::new();

    for item in items.iter() {
        let label = citation_display_label(item.number);
        let citation = item.citation;
        let text = if long_context {
            truncate_chars(
                item.packed_text.unwrap_or(&citation.excerpt),
                PACKED_TEXT_CHAR_LIMIT,
            )
        } else {
            truncate_chars(&citation.excerpt, EXCERPT_CHAR_LIMIT)
        };
        let block = match header {
            EvidenceHeader::Detailed => format!(
                "[{}]\nSource: {}\nAnchor: {}\nSupport: {}\nExcerpt: {}",
                item.number,
                citation.source_title,
                citation_anchor_label(citation),
                citation.support_strength,
                text
            ),
            EvidenceHeader::Compact => format!(
                "[{}] {} — {}\n{}",
                item.number, citation.source_title, citation.location, text
            ),
        };
        // Bound this new context independently: a very wide table or long
        // literal header must not defeat the excerpt and evidence budgets.
        // Preserve the full typed metadata in citations; disclose omission in
        // the prompt rather than truncating JSON into a misleading stamp.
        let metadata =
            serde_json::to_string(&citation.passage_metadata).expect("metadata is serializable");
        let metadata = if metadata.chars().count() > evidence_budget.saturating_mul(2).min(8_000) {
            "omitted for the evidence budget; no metadata values supplied here. Inspect the cited source for full declarations.".to_string()
        } else {
            metadata
        };
        let block = format!("{}\nPassage metadata (scope explicit: passage/table lines refer to the cited passage; sourceHeader lines refer to the version-bound source, not stitched neighbours): {}", block, metadata);
        let block_tokens = estimate_tokens(&block);
        if estimated + block_tokens > evidence_budget && !included.is_empty() {
            omitted.push(format!(
                "{} omitted to stay within the {} token evidence budget",
                label, evidence_budget
            ));
            continue;
        }
        estimated += block_tokens;
        included.push(label);
        evidence_blocks.push(block);
    }

    if long_context && !evidence_blocks.is_empty() {
        let recap = items
            .iter()
            .take(6)
            .map(|item| {
                format!(
                    "{}: {}",
                    citation_display_label(item.number),
                    truncate_chars(&item.citation.excerpt, 180)
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        evidence_blocks.push(format!(
            "Critical evidence recap for position-bias mitigation:\n{recap}"
        ));
        estimated += estimate_tokens(&recap);
    }

    if evidence_blocks.is_empty() && !query.trim().is_empty() {
        omitted.push("No evidence survived packing for this query.".to_string());
    }

    ContextPack {
        evidence: evidence_blocks.join("\n\n"),
        included_citation_labels: included,
        omitted_reasons: omitted,
        estimated_tokens: estimated,
    }
}

fn citation_display_label(number: usize) -> String {
    format!("[{number}]")
}

fn citation_anchor_label(citation: &ConversationCitation) -> String {
    citation
        .anchor_label
        .clone()
        .unwrap_or_else(|| citation.location.clone())
}

fn truncate_chars(value: &str, limit: usize) -> String {
    if value.chars().count() <= limit {
        return value.to_string();
    }
    let mut text = value
        .chars()
        .take(limit.saturating_sub(3))
        .collect::<String>();
    text.push_str("...");
    text
}

fn estimate_tokens(value: &str) -> usize {
    ((value.chars().count() as f32) / 4.0).ceil() as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_metadata_is_disclosed_without_overrunning_the_prompt_budget() {
        let mut citation = test_citation("large", "Relevant passage.");
        citation.passage_metadata.units.declarations.push(
            super::super::gr_types::GrMetadataDeclaration {
                value: "synthetic-unit ".repeat(20_000),
                line: 1,
            },
        );
        for header in [EvidenceHeader::Compact, EvidenceHeader::Detailed] {
            let pack = pack_evidence(
                "unit",
                "ask",
                &[PackableEvidence {
                    citation: &citation,
                    packed_text: None,
                    number: 1,
                }],
                16_000,
                header,
            );
            assert!(pack.evidence.contains("omitted for the evidence budget"));
            assert!(!pack.evidence.contains("synthetic-unit"));
            assert!(pack.estimated_tokens < evidence_budget_tokens("ask", 16_000));
            assert_eq!(citation.passage_metadata.units.declarations.len(), 1);
        }
    }

    fn test_citation(id: &str, excerpt: &str) -> ConversationCitation {
        ConversationCitation {
            passage_metadata: Default::default(),
            id: id.to_string(),
            source_id: "source".to_string(),
            source_title: "Source".to_string(),
            location: "report.pdf page 2".to_string(),
            anchor_kind: Some("page".to_string()),
            anchor_label: Some("Page 2".to_string()),
            page_number: Some(2),
            slide_number: None,
            timecode_start_seconds: None,
            timecode_end_seconds: None,
            bbox: None,
            passage_text: None,
            excerpt: excerpt.to_string(),
            support_strength: "medium".to_string(),
        }
    }

    #[test]
    fn default_result_count_scales_with_context_window() {
        assert_eq!(default_result_count(16_000), 5);
        assert_eq!(default_result_count(32_000), 8);
        assert_eq!(default_result_count(128_000), 8);
        assert_eq!(default_result_count(200_000), 12);
        assert_eq!(default_result_count(1_000_000), 12);
    }

    #[test]
    fn evidence_budget_grows_with_window_and_research_modes() {
        assert_eq!(evidence_budget_tokens("ask", 16_000), 3_500);
        assert_eq!(evidence_budget_tokens("ask", 32_000), 8_000);
        assert_eq!(evidence_budget_tokens("ask", 200_000), 24_000);
        assert_eq!(evidence_budget_tokens("ask", 1_000_000), 80_000);
        assert!(evidence_budget_tokens("deep_research", 32_000) > 8_000);
    }

    #[test]
    fn capabilities_map_provider_and_model_families() {
        let gemini = capabilities_for("google", "gemini-2.5-pro-1m");
        assert_eq!(gemini.context_window_tokens, 1_000_000);
        assert_eq!(gemini.answer_token_budget, 2_400);
        assert_eq!(gemini.locality, "cloud");

        let local = capabilities_for("ollama", "gemma4:e4b");
        assert_eq!(local.context_window_tokens, 16_000);
        assert_eq!(local.answer_token_budget, 1_200);
        assert!(!local.json_reliable);
        assert_eq!(local.locality, "local");

        // A family rule must not swallow a narrower sibling.
        assert_eq!(
            capabilities_for("qwen", "qwen3.8-max").context_window_tokens,
            1_000_000
        );
        assert_eq!(
            capabilities_for("qwen", "qwen3.8-flash").context_window_tokens,
            262_144
        );
    }

    /// CONTEXT LOCK: packing may be conservative about a model's window, never
    /// generous. A pack wider than the binding fills a request the provider
    /// then rejects mid-answer, so every model the desktop can offer is read
    /// from the catalog and checked here instead of trusted to review.
    #[test]
    fn packing_never_claims_a_wider_window_than_the_catalog() {
        const PROVIDER_TYPES: [&str; 15] = [
            "openai",
            "google",
            "groq",
            "xai",
            "meta",
            "deepseek",
            "mistral",
            "nvidia",
            "kimi",
            "qwen",
            "zai",
            "openrouter",
            "glasswork_pro",
            "glasswork_cloud",
            "anthropic",
        ];

        let mut checked = 0;
        for provider_type in PROVIDER_TYPES {
            for model in crate::model_catalog::models_for_provider(provider_type) {
                let Some(catalog_window) = model.context_length else {
                    continue;
                };
                let packed = capabilities_for(provider_type, &model.id).context_window_tokens;
                assert!(
                    packed <= catalog_window as usize,
                    "{provider_type}/{} packs {packed} tokens against a {catalog_window}-token catalog window",
                    model.id
                );
                checked += 1;
            }
        }
        assert!(
            checked > 100,
            "catalog coverage collapsed to {checked} bindings"
        );
    }

    #[test]
    fn long_context_pack_prefers_stitched_text_and_adds_recap() {
        let citation = test_citation("kc_one", "Chunk-scoped excerpt.");
        let stitched = "Stitched neighbour text with more context.";
        let items = vec![PackableEvidence {
            citation: &citation,
            packed_text: Some(stitched),
            number: 1,
        }];

        let pack = pack_evidence("query", "ask", &items, 200_000, EvidenceHeader::Detailed);

        assert!(pack.evidence.contains(stitched));
        assert!(pack.evidence.contains("Critical evidence recap"));
        // The recap stays excerpt-based for position-bias mitigation.
        assert!(pack.evidence.contains("[1]: Chunk-scoped excerpt."));
        assert_eq!(pack.included_citation_labels, vec!["[1]".to_string()]);
    }

    #[test]
    fn small_context_pack_uses_excerpts_without_recap() {
        let citation = test_citation("kc_one", "Chunk-scoped excerpt.");
        let items = vec![PackableEvidence {
            citation: &citation,
            packed_text: Some("Stitched neighbour text."),
            number: 1,
        }];

        let pack = pack_evidence("query", "ask", &items, 16_000, EvidenceHeader::Detailed);

        assert!(pack.evidence.contains("Chunk-scoped excerpt."));
        assert!(!pack.evidence.contains("Stitched neighbour text."));
        assert!(!pack.evidence.contains("Critical evidence recap"));
    }

    #[test]
    fn long_context_pack_truncates_stitched_text() {
        let citation = test_citation("kc_one", "Excerpt.");
        let stitched = "x".repeat(2_000);
        let items = vec![PackableEvidence {
            citation: &citation,
            packed_text: Some(&stitched),
            number: 1,
        }];

        let pack = pack_evidence("query", "ask", &items, 200_000, EvidenceHeader::Compact);

        let body_line = pack.evidence.lines().nth(1).expect("passage line");
        assert_eq!(body_line.chars().count(), 1_600);
        assert!(body_line.ends_with("..."));
    }

    #[test]
    fn compact_header_keeps_title_and_location_format() {
        let citation = test_citation("kc_one", "Padel refunds need 24 hour notice.");
        let items = vec![PackableEvidence {
            citation: &citation,
            packed_text: None,
            number: 1,
        }];

        let pack = pack_evidence("query", "ask", &items, 16_000, EvidenceHeader::Compact);

        assert!(pack
            .evidence
            .starts_with("[1] Source — report.pdf page 2\nPadel refunds"));
    }

    #[test]
    fn over_budget_blocks_are_omitted_with_reasons() {
        let long_excerpt = "word ".repeat(500);
        let first = test_citation("kc_one", &long_excerpt);
        let second = test_citation("kc_two", &long_excerpt);
        let third = test_citation("kc_three", &long_excerpt);
        let items = [&first, &second, &third]
            .into_iter()
            .enumerate()
            .map(|(index, citation)| PackableEvidence {
                citation,
                packed_text: None,
                number: index + 1,
            })
            .collect::<Vec<_>>();

        // 16k window -> 3,500 token budget; each 520-char block is ~135
        // tokens, so nothing is omitted at three items…
        let pack = pack_evidence("query", "ask", &items, 16_000, EvidenceHeader::Detailed);
        assert!(pack.omitted_reasons.is_empty());

        // …but 30 items exceed the budget and report each omission.
        let many = (0..30)
            .map(|index| PackableEvidence {
                citation: &first,
                packed_text: None,
                number: index + 1,
            })
            .collect::<Vec<_>>();
        let pack = pack_evidence("query", "ask", &many, 16_000, EvidenceHeader::Detailed);
        assert!(!pack.omitted_reasons.is_empty());
        assert!(pack.omitted_reasons[0].contains("token evidence budget"));
        assert!(pack.included_citation_labels.len() < 30);
    }

    #[test]
    fn empty_pack_reports_nothing_survived() {
        let pack = pack_evidence("query", "ask", &[], 16_000, EvidenceHeader::Detailed);

        assert!(pack.evidence.is_empty());
        assert_eq!(
            pack.omitted_reasons,
            vec!["No evidence survived packing for this query.".to_string()]
        );
    }
}
