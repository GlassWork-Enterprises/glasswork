use serde_json::Value;

use crate::agent::grounding::{contains_raw_citation_id, display_citation_numbers};
use crate::llm::{ChatClient, ChatResponse, Message, ModelTarget};
use crate::storage::gr::{ConversationCitation, GrClaim};
use crate::storage::gr_packing::{
    capabilities_for, pack_evidence, EvidenceHeader, GrModelCapabilities, PackableEvidence,
};
use crate::storage::settings as settings_store;

pub(crate) struct GrProvider {
    pub(crate) provider_type: String,
    pub(crate) model: String,
    pub(crate) api_key: Option<String>,
    pub(crate) base_url: Option<String>,
}

#[derive(Debug, Clone)]
struct EvidenceAssessment {
    citation_number: usize,
    verdict: String,
    support_strength: String,
}

/// The run's provider with its stored credential.
pub(crate) fn resolve_gr_provider(run: settings_store::ProviderSettings) -> GrProvider {
    choose_gr_provider(run, &|provider| {
        crate::commands::settings::stored_provider_key(provider)
            .ok()
            .flatten()
    })
}

/// The provider a rescued Grounded Research answer uses: always the run's
/// own, so the answer stays inside the run's inference grant (POL-03),
/// whatever the app default or the other stored keys. A provider that
/// cannot answer fails its calls, and the analysis keeps its deterministic
/// answer; no other provider substitutes. `api_key` answers with the stored
/// credential for a provider. Separate from [`resolve_gr_provider`] so the
/// POL-03 trap (`p0_safety::inference_scope`) can drive it without the
/// credential store.
pub(crate) fn choose_gr_provider(
    run: settings_store::ProviderSettings,
    api_key: &dyn Fn(&str) -> Option<String>,
) -> GrProvider {
    GrProvider {
        api_key: api_key(&run.provider_type),
        provider_type: run.provider_type,
        model: run.model,
        base_url: run.base_url,
    }
}

pub(crate) fn build_grounded_answer_messages_for_provider(
    query: &str,
    mode: &str,
    citations: &[ConversationCitation],
    provider: &GrProvider,
) -> Vec<Message> {
    let capabilities = capabilities_for(&provider.provider_type, &provider.model);
    build_grounded_answer_messages_with_capabilities(query, mode, citations, &capabilities)
}

fn build_grounded_answer_messages_with_capabilities(
    query: &str,
    mode: &str,
    citations: &[ConversationCitation],
    capabilities: &GrModelCapabilities,
) -> Vec<Message> {
    // Panel citations carry chunk-scoped excerpts only; stitched packed_text
    // is an agent-path input, so the pack stays excerpt-based here.
    let items = citations
        .iter()
        .enumerate()
        .map(|(index, citation)| PackableEvidence {
            citation,
            packed_text: None,
            number: index + 1,
        })
        .collect::<Vec<_>>();
    let pack = pack_evidence(
        query,
        mode,
        &items,
        capabilities.context_window_tokens,
        EvidenceHeader::Detailed,
    );
    let omitted = if pack.omitted_reasons.is_empty() {
        String::new()
    } else {
        format!(
            "\n\nOmitted context:\n{}",
            pack.omitted_reasons
                .iter()
                .map(|reason| format!("- {reason}"))
                .collect::<Vec<_>>()
                .join("\n")
        )
    };
    let included = pack.included_citation_labels.join(", ");

    vec![
        Message::system(
            "You are Grounded Research, a source-grounded research assistant inside GlassWork. \
             Use only the evidence passages supplied by the user. \
             Every factual sentence must include one or more numbered citations exactly as provided, such as [1]. \
             Do not expose internal citation IDs, source titles, URLs, or invented citations. \
             If the evidence does not support an answer, reply exactly: Not found in sources. \
             Mention contradictions and weak support when the evidence shows them. \
             Do not use outside knowledge, even if you know the answer.",
        ),
        Message::user(format!(
            "Mode: {mode}\nQuestion: {query}\nProvider context: {} tokens, answer budget: {} tokens, locality: {}, jsonReliable: {}, citationReliable: {}\nIncluded citations: {included}\nEstimated packed tokens: {}\n\nEvidence pack:\n{}{}\n\nAnswer contract:\n- Use only the evidence pack.\n- Every factual sentence needs an exact numbered citation.\n- Never print internal citation IDs.\n- If the evidence is insufficient, reply exactly: Not found in sources.",
            capabilities.context_window_tokens,
            capabilities.answer_token_budget,
            capabilities.locality,
            capabilities.json_reliable,
            capabilities.citation_reliable,
            pack.estimated_tokens,
            pack.evidence,
            omitted
        )),
    ]
}

fn build_evidence_rerank_messages(
    query: &str,
    mode: &str,
    citations: &[ConversationCitation],
) -> Vec<Message> {
    let evidence = citations
        .iter()
        .enumerate()
        .map(|(index, citation)| {
            format!(
                "[{}]\nSource: {}\nLocation: {}\nExcerpt: {}",
                index + 1,
                citation.source_title,
                citation.location,
                citation.excerpt
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n");

    vec![
        Message::system(
            "You are an evidence reranker for Grounded Research. \
             Use only the provided excerpts. \
             Mark a passage as supports only when it directly helps answer the question. \
             Mark partial when it is useful context but not enough on its own. \
             Mark irrelevant when it does not help answer the question. \
             Return only JSON.",
        ),
        Message::user(format!(
            "Mode: {mode}\nQuestion: {query}\n\nEvidence passages:\n{evidence}\n\n\
             Return JSON exactly like: \
             {{\"citations\":[{{\"number\":1,\"verdict\":\"supports|partial|irrelevant\",\"supportStrength\":\"strong|medium|weak\"}}]}}"
        )),
    ]
}

pub(crate) async fn rerank_evidence(
    manager: &dyn ChatClient,
    provider: &GrProvider,
    query: &str,
    mode: &str,
    citations: &[ConversationCitation],
) -> Result<Option<Vec<ConversationCitation>>, Box<dyn std::error::Error + Send + Sync>> {
    let messages = build_evidence_rerank_messages(query, mode, citations);
    let response = manager
        .chat_one_shot(
            ModelTarget::new(
                &provider.provider_type,
                &provider.model,
                provider.api_key.as_deref(),
                provider.base_url.as_deref(),
            ),
            messages,
            None,
        )
        .await;
    let response = match response {
        Ok(response) => response,
        Err(error)
            if error
                .downcast_ref::<crate::spending::SpendingDenied>()
                .is_some() =>
        {
            return Err(error)
        }
        Err(_) => return Ok(None),
    };
    let Some(assessments) = response
        .complete_text()
        .and_then(parse_evidence_assessments)
    else {
        return Ok(None);
    };
    Ok(Some(apply_evidence_assessments(citations, &assessments)))
}

fn parse_evidence_assessments(answer: &str) -> Option<Vec<EvidenceAssessment>> {
    let payload = extract_json_payload(answer)?;
    let parsed = serde_json::from_str::<Value>(&payload).ok()?;
    let items = parsed
        .get("citations")
        .and_then(Value::as_array)
        .or_else(|| parsed.get("evidence").and_then(Value::as_array))
        .or_else(|| parsed.as_array())?;

    let mut assessments = Vec::new();
    for item in items {
        let Some(citation_number) = assessment_citation_number(item) else {
            continue;
        };
        let verdict = item
            .get("verdict")
            .and_then(Value::as_str)
            .unwrap_or("irrelevant")
            .trim()
            .to_lowercase();
        let support_strength = item
            .get("supportStrength")
            .and_then(Value::as_str)
            .or_else(|| item.get("support_strength").and_then(Value::as_str))
            .unwrap_or(match verdict.as_str() {
                "supports" | "support" | "supported" => "strong",
                "partial" | "partially_supported" => "medium",
                _ => "weak",
            })
            .trim()
            .to_lowercase();

        assessments.push(EvidenceAssessment {
            citation_number,
            verdict,
            support_strength,
        });
    }

    (!assessments.is_empty()).then_some(assessments)
}

fn assessment_citation_number(item: &Value) -> Option<usize> {
    item.get("number")
        .and_then(Value::as_u64)
        .or_else(|| item.get("citationNumber").and_then(Value::as_u64))
        .or_else(|| item.get("citation_number").and_then(Value::as_u64))
        .and_then(|value| usize::try_from(value).ok())
        .or_else(|| {
            item.get("id")
                .and_then(Value::as_str)
                .or_else(|| item.get("citation").and_then(Value::as_str))
                .and_then(number_from_citation_label)
        })
        .filter(|number| *number > 0)
}

fn number_from_citation_label(value: &str) -> Option<usize> {
    let trimmed = value.trim().trim_start_matches('[').trim_end_matches(']');
    trimmed.parse::<usize>().ok()
}

fn apply_evidence_assessments(
    citations: &[ConversationCitation],
    assessments: &[EvidenceAssessment],
) -> Vec<ConversationCitation> {
    let by_number = assessments
        .iter()
        .map(|assessment| (assessment.citation_number, assessment))
        .collect::<std::collections::HashMap<_, _>>();

    citations
        .iter()
        .enumerate()
        .filter_map(|citation| {
            let (index, citation) = citation;
            let assessment = by_number.get(&(index + 1))?;
            let useful = matches!(
                assessment.verdict.as_str(),
                "supports" | "support" | "supported" | "partial" | "partially_supported"
            );
            if !useful {
                return None;
            }

            let mut citation = citation.clone();
            citation.support_strength = match assessment.support_strength.as_str() {
                "strong" | "high" => "strong",
                "medium" | "partial" => "medium",
                _ => "weak",
            }
            .to_string();
            Some(citation)
        })
        .take(8)
        .collect()
}

pub(crate) fn local_evidence_rerank(
    query: &str,
    citations: &[ConversationCitation],
) -> Vec<ConversationCitation> {
    if query.trim().is_empty() {
        return citations.iter().take(8).cloned().collect();
    }

    citations
        .iter()
        .filter(|citation| citation.support_strength != "weak")
        .take(8)
        .cloned()
        .collect()
}

pub(crate) fn deterministic_grounded_answer(
    mode: &str,
    citations: &[ConversationCitation],
) -> String {
    if citations.is_empty() {
        return "Not found in sources.".to_string();
    }

    let mut lines = vec![format!(
        "{} answer grounded in verified source passages.",
        mode_label(mode)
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

fn mode_label(mode: &str) -> &'static str {
    match mode {
        "analyze" => "Analysis",
        "deep_research" => "Deep Research",
        "generate" => "Generated",
        "monitor" => "Monitoring",
        _ => "Ask",
    }
}

pub(crate) fn claims_for_citations(
    citations: &[ConversationCitation],
    query: &str,
) -> Vec<GrClaim> {
    citations
        .iter()
        .take(5)
        .map(|citation| GrClaim {
            id: format!("kclaim_{}", citation.id),
            title: if query.trim().is_empty() {
                format!("Claim from {}", citation.source_title)
            } else {
                format!("Evidence for {}", query.trim())
            },
            text: citation.excerpt.clone(),
            citation_ids: vec![citation.id.clone()],
            confidence: match citation.support_strength.as_str() {
                "strong" => 0.9,
                "medium" => 0.72,
                _ => 0.5,
            },
            missing_evidence: if citation.support_strength == "weak" {
                vec!["Needs stronger direct support.".to_string()]
            } else {
                Vec::new()
            },
            agreeing_citation_ids: Vec::new(),
            disagreeing_citation_ids: Vec::new(),
        })
        .collect()
}

/// What became of a model-written rescue.
#[derive(Debug, PartialEq)]
pub(crate) enum CandidateCheck<'a> {
    Supported(&'a str),
    Rejected,
    /// The answer check failed or returned no verdict, so nothing is known
    /// about the candidate. The user is told.
    NotChecked,
}

/// A model-written rescue can replace the evidence-derived answer only when a
/// complete candidate passes both the citation check and an affirmative verdict.
pub(crate) async fn verified_candidate<'a>(
    manager: &dyn ChatClient,
    provider: &GrProvider,
    question: &str,
    response: &'a ChatResponse,
    citations: &[ConversationCitation],
) -> Result<CandidateCheck<'a>, Box<dyn std::error::Error + Send + Sync>> {
    let Some(answer) = response
        .complete_text()
        .filter(|answer| is_valid_grounded_answer(answer, citations))
    else {
        return Ok(CandidateCheck::Rejected);
    };
    let verdict = verify_grounded_answer(manager, provider, question, answer, citations).await?;
    Ok(match verdict {
        Some(true) => CandidateCheck::Supported(answer),
        Some(false) => CandidateCheck::Rejected,
        None => CandidateCheck::NotChecked,
    })
}

/// `None` when the check failed or its reply holds no verdict.
pub(crate) async fn verify_grounded_answer(
    manager: &dyn ChatClient,
    provider: &GrProvider,
    query: &str,
    answer: &str,
    citations: &[ConversationCitation],
) -> Result<Option<bool>, Box<dyn std::error::Error + Send + Sync>> {
    let messages = build_answer_verification_messages(query, answer, citations);
    let response = manager
        .chat_one_shot(
            ModelTarget::new(
                &provider.provider_type,
                &provider.model,
                provider.api_key.as_deref(),
                provider.base_url.as_deref(),
            ),
            messages,
            None,
        )
        .await;
    let response = match response {
        Ok(response) => response,
        Err(error)
            if error
                .downcast_ref::<crate::spending::SpendingDenied>()
                .is_some() =>
        {
            return Err(error)
        }
        Err(error) => {
            tracing::warn!("Grounded Research answer check failed: {error}");
            return Ok(None);
        }
    };
    Ok(response.complete_text().and_then(parse_answer_verification))
}

fn build_answer_verification_messages(
    query: &str,
    answer: &str,
    citations: &[ConversationCitation],
) -> Vec<Message> {
    let evidence = citations
        .iter()
        .enumerate()
        .map(|(index, citation)| {
            format!(
                "[{}]\nSource: {}\nExcerpt: {}",
                index + 1,
                citation.source_title,
                citation.excerpt
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n");

    vec![
        Message::system(
            "You verify grounded answers. \
             Return supported=true only if every factual claim in the answer is supported by the cited excerpts. \
             Return supported=false for outside facts, uncited factual claims, or invented citations. \
             Return only JSON.",
        ),
        Message::user(format!(
            "Question: {query}\n\nEvidence:\n{evidence}\n\nAnswer:\n{answer}\n\n\
             Return JSON exactly like: {{\"supported\":true,\"issues\":[]}}"
        )),
    ]
}

fn parse_answer_verification(answer: &str) -> Option<bool> {
    let payload = extract_json_payload(answer)?;
    let parsed = serde_json::from_str::<Value>(&payload).ok()?;
    parsed
        .get("supported")
        .and_then(Value::as_bool)
        .or_else(|| parsed.get("isSupported").and_then(Value::as_bool))
}

pub(crate) fn is_valid_grounded_answer(answer: &str, citations: &[ConversationCitation]) -> bool {
    let trimmed = answer.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.eq_ignore_ascii_case("not found in sources.") {
        return true;
    }

    if contains_raw_citation_id(trimmed) {
        return false;
    }

    let citation_numbers = display_citation_numbers(trimmed);
    if citation_numbers.is_empty() {
        return false;
    }
    if citation_numbers
        .iter()
        .any(|number| *number == 0 || *number > citations.len())
    {
        return false;
    }

    uncited_factual_sentences(trimmed, citations.len()).is_empty()
}

fn uncited_factual_sentences(answer: &str, citation_count: usize) -> Vec<&str> {
    answer
        .lines()
        .flat_map(split_sentences)
        .map(clean_sentence)
        .filter(|sentence| !sentence.is_empty())
        .filter(|sentence| !is_nonfactual_sentence(sentence))
        .filter(|sentence| !has_display_citation(sentence, citation_count))
        .collect()
}

fn has_display_citation(sentence: &str, citation_count: usize) -> bool {
    display_citation_numbers(sentence)
        .iter()
        .any(|number| *number > 0 && *number <= citation_count)
}

fn split_sentences(line: &str) -> Vec<&str> {
    let mut sentences = Vec::new();
    let mut start = 0usize;
    for (index, ch) in line.char_indices() {
        if matches!(ch, '.' | '!' | '?') {
            if start < index {
                sentences.push(&line[start..index]);
            }
            start = index + ch.len_utf8();
        }
    }
    if start < line.len() {
        sentences.push(&line[start..]);
    }
    sentences
}

fn clean_sentence(sentence: &str) -> &str {
    sentence
        .trim()
        .trim_start_matches(|ch: char| {
            ch.is_ascii_digit() || matches!(ch, '-' | '*' | ')' | '(' | '.' | ':' | ';' | ' ')
        })
        .trim()
}

fn is_nonfactual_sentence(sentence: &str) -> bool {
    let lower = sentence.to_lowercase();
    let word_count = sentence.split_whitespace().count();
    word_count <= 3
        || sentence.ends_with(':')
        || lower.starts_with("not found in sources")
        || lower.starts_with("missing evidence")
        || lower.starts_with("source")
        || lower.starts_with("citation")
        || lower.starts_with("answer")
        || lower.starts_with("summary")
        || lower.starts_with("based on the provided evidence")
}

fn extract_json_payload(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        return Some(trimmed.to_string());
    }
    if let Some(start) = trimmed.find("```") {
        let after = &trimmed[start + 3..];
        let after = after.strip_prefix("json").unwrap_or(after).trim_start();
        if let Some(end) = after.find("```") {
            let payload = after[..end].trim();
            if payload.starts_with('{') || payload.starts_with('[') {
                return Some(payload.to_string());
            }
        }
    }
    let object_start = trimmed.find('{');
    let object_end = trimmed.rfind('}');
    if let (Some(start), Some(end)) = (object_start, object_end) {
        if end > start {
            return Some(trimmed[start..=end].to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    struct RefusedModel;
    #[async_trait::async_trait]
    impl ChatClient for RefusedModel {
        async fn chat(
            &self,
            _target: ModelTarget<'_>,
            _messages: Vec<Message>,
            _tools: Option<&[crate::llm::ToolDefinition]>,
        ) -> Result<crate::llm::ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
            Err(Box::new(crate::spending::SpendingDenied(
                "Synthetic allowance exhausted".into(),
            )))
        }
    }
    #[tokio::test]
    async fn rescue_reranking_and_verification_propagate_spending_refusals() {
        let provider = GrProvider {
            provider_type: "openai".into(),
            model: "synthetic".into(),
            api_key: None,
            base_url: None,
        };
        let citations = vec![test_citation("citation", "Synthetic evidence")];
        let error = rerank_evidence(
            &RefusedModel,
            &provider,
            "Synthetic query",
            "ask",
            &citations,
        )
        .await
        .unwrap_err();
        assert!(error
            .downcast_ref::<crate::spending::SpendingDenied>()
            .is_some());
        let error = verify_grounded_answer(
            &RefusedModel,
            &provider,
            "Synthetic query",
            "Answer [1]",
            &citations,
        )
        .await
        .unwrap_err();
        assert!(error
            .downcast_ref::<crate::spending::SpendingDenied>()
            .is_some());
    }

    /// Each standalone model call carries its own instructions, the question
    /// and the cited excerpts: no session prompt, history or tools.
    #[tokio::test]
    async fn standalone_requests_carry_nothing_from_the_session() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let provider = GrProvider {
            provider_type: "custom".into(),
            model: "synthetic".into(),
            api_key: Some("synthetic-placeholder".into()),
            base_url: Some(format!("http://{}/v1", listener.local_addr().unwrap())),
        };
        let server = std::thread::spawn(move || {
            [
                r#"{"citations":[{"number":1,"verdict":"supports"}]}"#,
                r#"{"supported":true}"#,
            ]
            .map(|reply| {
                let (mut stream, _) = listener.accept().unwrap();
                let mut raw = Vec::new();
                let body = loop {
                    let mut chunk = [0; 4096];
                    let read = stream.read(&mut chunk).unwrap();
                    raw.extend_from_slice(&chunk[..read]);
                    let text = String::from_utf8_lossy(&raw);
                    if let Some((_, body)) = text.split_once("\r\n\r\n") {
                        if let Ok(body) = serde_json::from_str::<Value>(body) {
                            break body;
                        }
                    }
                    assert!(read > 0, "request ended before its JSON body");
                };
                let answer = serde_json::json!({
                    "id": "synthetic", "model": "synthetic",
                    "choices": [{"index": 0, "finish_reason": "stop",
                        "message": {"role": "assistant", "content": reply}}]
                })
                .to_string();
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                )
                .unwrap();
                body
            })
        });

        let manager = crate::llm::LlmManager::new();
        let citations = [test_citation("invoice", "The invoice total is 125.")];
        let question = "What is the invoice total?";
        let kept = rerank_evidence(&manager, &provider, question, "ask", &citations)
            .await
            .unwrap();
        assert_eq!(kept.map(|kept| kept.len()), Some(1));
        let verdict =
            verify_grounded_answer(&manager, &provider, question, "It is 125 [1].", &citations)
                .await
                .unwrap();
        assert_eq!(verdict, Some(true));

        let expected = [
            build_evidence_rerank_messages(question, "ask", &citations),
            build_answer_verification_messages(question, "It is 125 [1].", &citations),
        ];
        for (body, expected) in server.join().unwrap().iter().zip(expected) {
            assert!(body.get("tools").is_none(), "{body}");
            let sent = body["messages"].as_array().unwrap();
            assert_eq!(sent.len(), 2, "{body}");
            for (sent, expected) in sent.iter().zip(&expected) {
                assert_eq!(sent["role"], serde_json::json!(expected.role));
                assert_eq!(sent["content"], serde_json::json!(expected.content));
            }
        }
    }

    fn test_citation(id: &str, excerpt: &str) -> ConversationCitation {
        ConversationCitation {
            passage_metadata: Default::default(),
            id: id.to_string(),
            source_id: "source".to_string(),
            source_title: "Source".to_string(),
            location: "local".to_string(),
            anchor_kind: Some("chunk".to_string()),
            anchor_label: Some("Chunk 1".to_string()),
            page_number: None,
            slide_number: None,
            timecode_start_seconds: None,
            timecode_end_seconds: None,
            bbox: None,
            passage_text: None,
            excerpt: excerpt.to_string(),
            support_strength: "medium".to_string(),
        }
    }

    #[tokio::test]
    async fn only_a_complete_affirmative_verdict_promotes_a_rescue_candidate() {
        use crate::agent::transcript::ReplayChatClient;
        use CandidateCheck::{NotChecked, Rejected, Supported};
        let provider = GrProvider {
            provider_type: "ollama".into(),
            model: "fixture".into(),
            api_key: None,
            base_url: None,
        };
        let citations = [test_citation("invoice", "The invoice total is 125.")];
        let reply = |text: &str, limited: bool| {
            serde_json::from_value::<ChatResponse>(serde_json::json!({
                "model": "fixture", "content": text, "outputLimitReached": limited
            }))
            .unwrap()
        };

        // A check that fails (no scripted reply), is cut short or returns no
        // verdict is not a rejection: the user hears that it gave no result.
        for (candidate, verdict, expected, remaining) in [
            (reply("Not found in sources.", false), None, NotChecked, 0),
            (
                reply("The invoice total is 125 [1].", false),
                Some(reply(r#"{"supported":true}"#, false)),
                Supported("The invoice total is 125 [1]."),
                0,
            ),
            (
                reply("The invoice total is 999 [1].", false),
                Some(reply(r#"{"supported":false}"#, false)),
                Rejected,
                0,
            ),
            (
                reply("The invoice total is 999 [1].", false),
                Some(reply("malformed", false)),
                NotChecked,
                0,
            ),
            (
                reply("The invoice total is 999 [1].", false),
                None,
                NotChecked,
                0,
            ),
            (
                reply("The invoice total is 999 [1].", false),
                Some(reply(r#"{"supported":true}"#, true)),
                NotChecked,
                0,
            ),
            (
                reply("The invoice total is 999 [1].", true),
                Some(reply(r#"{"supported":true}"#, false)),
                Rejected,
                1,
            ),
        ] {
            let client = ReplayChatClient::new(verdict.into_iter().collect(), Default::default());
            let answer = verified_candidate(
                &client,
                &provider,
                "What is the invoice total?",
                &candidate,
                &citations,
            )
            .await
            .unwrap();
            assert_eq!(answer, expected);
            assert_eq!(client.unserved(), remaining);
        }
    }

    #[test]
    fn evidence_assessment_parser_filters_irrelevant_passages() {
        let citations = vec![
            test_citation(
                "kc_one",
                "The report calls football soccer in the US market.",
            ),
            test_citation("kc_two", "This passage is about something else."),
        ];
        let response = r#"{
            "citations": [
                {"number":1,"verdict":"supports","supportStrength":"strong"},
                {"number":2,"verdict":"irrelevant","supportStrength":"weak"}
            ]
        }"#;

        let assessments = parse_evidence_assessments(response).expect("assessments");
        let filtered = apply_evidence_assessments(&citations, &assessments);

        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].id, "kc_one");
        assert_eq!(filtered[0].support_strength, "strong");
    }

    #[test]
    fn answer_verification_parser_accepts_supported_json() {
        assert_eq!(
            parse_answer_verification(r#"{"supported":true,"issues":[]}"#),
            Some(true)
        );
        assert_eq!(
            parse_answer_verification(
                r#"```json
                {"supported":false,"issues":["unsupported claim"]}
            ```"#
            ),
            Some(false)
        );
    }

    #[test]
    fn grounded_answer_validator_rejects_uncited_factual_sentences() {
        let citations = vec![test_citation(
            "kc_one",
            "The policy requires written notice within ten business days.",
        )];

        assert!(is_valid_grounded_answer(
            "The policy requires written notice within ten business days [1].",
            &citations
        ));
        assert!(!is_valid_grounded_answer(
            "The policy requires written notice within ten business days [1]. It also renews automatically.",
            &citations
        ));
    }

    #[test]
    fn grounded_answer_validator_rejects_invented_or_raw_citations() {
        let citations = vec![test_citation("kc_one", "Supported evidence.")];

        assert!(!is_valid_grounded_answer(
            "Supported evidence [1]. Unsupported evidence [2].",
            &citations
        ));
        assert!(!is_valid_grounded_answer(
            "Supported evidence [kc_one].",
            &citations
        ));
    }

    #[test]
    fn provider_context_pack_expands_for_long_context_models() {
        let citations = vec![test_citation(
            "kc_one",
            "The source states that source summaries, anchors, and parent chunks should be packed for long-context synthesis.",
        )];
        let provider = GrProvider {
            provider_type: "google".to_string(),
            model: "gemini-3.8-flash".to_string(),
            api_key: None,
            base_url: None,
        };

        let messages = build_grounded_answer_messages_for_provider(
            "how should context be packed",
            "analyze",
            &citations,
            &provider,
        );
        let user_message = &messages[1].content;

        let window = crate::model_catalog::model_facts("google", "gemini-3.8-flash")
            .unwrap()
            .context_window_tokens;
        assert!(window >= 1_000_000);
        assert!(user_message.contains(&format!("Provider context: {window} tokens")));
        assert!(user_message.contains("Critical evidence recap"));
        assert!(user_message.contains("[1]"));
        assert!(!user_message.contains("kc_one"));
    }
}
