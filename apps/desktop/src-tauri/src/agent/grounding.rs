//! # Architectural grounding enforcement for Grounded Research runs
//!
//! The Grounded Research contract ("retrieve before you answer, cite every
//! claim") was previously enforced only by prose in the profile prompt.
//! This module moves it into run state:
//!
//! - [`GroundingLedger`] records every successful first-class retrieval
//!   (a corpus-scope `search` or a bound live-spreadsheet `inspect` query) and the citation
//!   markers shown to the model. Recording happens on every profile (harmless
//!   bookkeeping); enforcement is gated to Grounded Research inside the loop.
//! - [`verify_grounded_answer`] runs deterministic checks against a terminal
//!   answer. No LLM verification pass lives in core; a semantic
//!   claim-support check is an extension point layered on the same verdict
//!   shape.
//!
//! This is a QUALITY path and fails OPEN: the loop grants exactly one
//! `<system_reminder>` revision round, then returns the answer anyway and
//! emits `AgentEvent::GroundingWarning`. Contrast the ingestion policy gate
//! in `gr_book_tools`, a security path that fails CLOSED.
//!
//! Citation numbers are STABLE while the model works: the ledger assigns each
//! retrieved passage a number the first time a query shows it. At finalization,
//! repeated uses that resolve to different claim anchors are split into dense
//! user-facing numbers, so every persisted chip identifies one exact passage.

use super::evidence::EvidenceRegistry;
use std::collections::HashMap;

/// Backward-compatible name for the strict Grounded Research policy layer.
/// The underlying registry is general and also records web, document, file,
/// and connector evidence for Workroom and Chat.
pub type GroundingLedger = EvidenceRegistry;

/// Rewrite the answer's citation markers to dense sequential numbers in
/// first-appearance order (`[2]` and `[5]` become `[1]` and `[2]`), so the
/// user-facing answer never shows gaps from uncited registry entries.
/// `mapping` is old registry number → new dense number; markers without a
/// mapping are kept verbatim.
pub fn renumber_citation_markers(answer: &str, mapping: &HashMap<usize, usize>) -> String {
    let pattern =
        regex::Regex::new(r"\[([0-9][0-9\s,;]*)\]").expect("valid display citation regex");
    pattern
        .replace_all(answer, |captures: &regex::Captures<'_>| {
            let content = &captures[1];
            let renumbered = content
                .split(|ch: char| !ch.is_ascii_digit())
                .filter(|part| !part.is_empty())
                .map(|part| match part.parse::<usize>() {
                    Ok(number) => mapping
                        .get(&number)
                        .map(|new| new.to_string())
                        .unwrap_or_else(|| part.to_string()),
                    Err(_) => part.to_string(),
                })
                .collect::<Vec<_>>()
                .join(", ");
            if renumbered.is_empty() {
                captures[0].to_string()
            } else {
                format!("[{renumbered}]")
            }
        })
        .into_owned()
}

/// Outcome of the deterministic grounded-answer checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroundingVerdict {
    Pass,
    Fail { reasons: Vec<String> },
}

/// Deterministic grounded-answer checks. Refusals and clarifying questions
/// pass unconditionally — telling the user the sources are silent, or asking
/// what they mean, is the contract-correct move and needs no citations.
pub fn verify_grounded_answer(answer: &str, ledger: &GroundingLedger) -> GroundingVerdict {
    let trimmed = answer.trim();
    if trimmed.is_empty() || is_refusal_or_clarification(trimmed) {
        return GroundingVerdict::Pass;
    }

    let mut reasons = Vec::new();
    if ledger.grounded_query_calls == 0 {
        reasons.push(
            "the answer was produced without a source retrieval (a corpus-scope search or a bound live-spreadsheet inspect query)"
                .to_string(),
        );
    }
    if contains_raw_citation_id(trimmed) {
        reasons.push("the answer exposes a raw internal citation id (kc_…)".to_string());
    }
    let citation_numbers = display_citation_numbers(trimmed);
    if citation_numbers.is_empty() {
        reasons.push("the answer contains no [n] citation markers".to_string());
    } else if let Some(out_of_range) = citation_numbers
        .iter()
        .find(|number| **number == 0 || **number > ledger.citation_count())
    {
        reasons.push(format!(
            "the answer cites [{out_of_range}] but retrieval only registered citations [1]..[{}]",
            ledger.citation_count()
        ));
    }

    if reasons.is_empty() {
        GroundingVerdict::Pass
    } else {
        GroundingVerdict::Fail { reasons }
    }
}

/// A short confirmation naming an output observed on disk is backed by
/// the run receipt. Any additional claim or citation goes through the
/// ordinary evidence checks.
pub(super) fn is_file_receipt(answer: &str, outputs: &[std::path::PathBuf]) -> bool {
    let mut rest = answer.to_owned();
    let mut found = false;
    for output in outputs {
        let Some(path) = output.to_str() else {
            continue;
        };
        if !path.is_empty() && rest.contains(path) {
            rest = rest.replace(path, " ");
            if let Some(name) = output.file_name().and_then(|name| name.to_str()) {
                rest = rest.replace(name, " ");
            }
            found = true;
        }
    }
    found
        && rest
            .to_ascii_lowercase()
            .split(|c: char| c.is_whitespace() || ".,:!*_`[]()".contains(c))
            .all(|token| {
                matches!(
                    token,
                    "" | "i"
                        | "the"
                        | "your"
                        | "a"
                        | "it"
                        | "as"
                        | "to"
                        | "at"
                        | "in"
                        | "and"
                        | "done"
                        | "saved"
                        | "exported"
                        | "moved"
                        | "converted"
                        | "file"
                        | "copy"
                        | "document"
                        | "pdf"
                        | "docx"
                        | "word"
                        | "open"
                        | "download"
                )
            })
}

#[test]
fn file_receipts_require_a_known_path_and_no_other_claims() {
    let outputs = vec![std::path::PathBuf::from("/project/My file.pdf")];
    assert!(is_file_receipt(
        "Saved the PDF to `/project/My file.pdf`.",
        &outputs
    ));
    assert!(is_file_receipt(
        "Done! [My file.pdf](/project/My file.pdf)",
        &outputs
    ));
    assert!(!is_file_receipt("Saved /other.pdf", &outputs));
    assert!(!is_file_receipt("Saved /project/My file.pdf [1]", &outputs));
    assert!(!is_file_receipt(
        "Saved /project/My file.pdf. Revenues rose.",
        &outputs
    ));
}

/// Citation checks for Workroom, Workbench, and Chat. These profiles may answer
/// from general knowledge when no evidence tool ran; once a source-bearing
/// tool returns evidence, factual output must resolve to that run registry.
pub fn verify_evidence_answer(answer: &str, ledger: &GroundingLedger) -> GroundingVerdict {
    let trimmed = answer.trim();
    if ledger.evidence_count() == 0 || trimmed.is_empty() || is_refusal_or_clarification(trimmed) {
        return GroundingVerdict::Pass;
    }

    let mut reasons = Vec::new();
    if contains_raw_citation_id(trimmed) {
        reasons.push("the answer exposes a raw internal citation id (kc_…)".to_string());
    }
    let citation_numbers = display_citation_numbers(trimmed);
    if citation_numbers.is_empty() {
        reasons.push(
            "the answer used retrieved evidence but contains no [n] citation markers".to_string(),
        );
    } else if let Some(out_of_range) = citation_numbers
        .iter()
        .find(|number| **number == 0 || **number > ledger.evidence_count())
    {
        reasons.push(format!(
            "the answer cites [{out_of_range}] but this run registered evidence [1]..[{}]",
            ledger.evidence_count()
        ));
    }

    if reasons.is_empty() {
        GroundingVerdict::Pass
    } else {
        GroundingVerdict::Fail { reasons }
    }
}

/// The one revision round the loop grants on a failed check. User-role so
/// it survives providers that collapse consecutive system content.
pub fn revision_reminder(reasons: &[String]) -> String {
    let bullet_list = reasons
        .iter()
        .map(|reason| format!("- {reason}"))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "<system_reminder>\nYour previous answer failed the grounded-answer check:\n{bullet_list}\n\nRevise it now. If you have not retrieved evidence, call search with scope 'corpus' or query the relevant bound live spreadsheet with an inspect query request. Support every factual claim with [n] citation markers matching retrieved passages, and never print internal citation ids. If the sources do not cover the question, reply that the sources don't cover this.\n</system_reminder>"
    )
}

pub fn evidence_revision_reminder(reasons: &[String]) -> String {
    let bullet_list = reasons
        .iter()
        .map(|reason| format!("- {reason}"))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "<system_reminder>\nYour previous answer failed the citation check:\n{bullet_list}\n\nRevise it now. Cite every factual claim derived from tool evidence with the stable [n] numbers returned by the tools. Do not invent markers or expose internal ids. General-knowledge statements that do not rely on retrieved evidence do not need a citation.\n</system_reminder>"
    )
}

/// Deterministic refusal/clarification detection. An answer that ends by
/// asking the user a question, or that uses the contract's refusal phrasing,
/// is exempt from citation checks. Coarse on purpose: a mixed answer that
/// buries claims next to a "sources don't cover X" caveat slips through,
/// which is the correct bias for a fail-open quality gate.
fn is_refusal_or_clarification(trimmed: &str) -> bool {
    if trimmed.ends_with('?') {
        return true;
    }
    let lower = trimmed.to_lowercase();
    lower.contains("not found in sources")
        || lower.contains("sources don't cover")
        || lower.contains("sources do not cover")
}

/// Every display citation number (`[3]`, `[1, 2]`, `[4; 5]`) in `value`.
pub fn display_citation_numbers(value: &str) -> Vec<usize> {
    let pattern =
        regex::Regex::new(r"\[([0-9][0-9\s,;]*)\]").expect("valid display citation regex");
    let mut numbers = Vec::new();
    for capture in pattern.captures_iter(value) {
        if let Some(content) = capture.get(1) {
            for part in content.as_str().split(|ch: char| !ch.is_ascii_digit()) {
                if part.is_empty() {
                    continue;
                }
                if let Ok(number) = part.parse::<usize>() {
                    numbers.push(number);
                }
            }
        }
    }
    numbers
}

/// True when `value` leaks an internal citation id (`kc_…`) instead of a
/// display marker.
pub fn contains_raw_citation_id(value: &str) -> bool {
    value
        .split(|ch: char| !(ch.is_alphanumeric() || ch == '_' || ch == '-'))
        .any(|token| token.starts_with("kc_"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::gr::ConversationCitation;

    pub(crate) fn test_citation(id: &str) -> ConversationCitation {
        ConversationCitation {
            id: id.to_string(),
            source_id: format!("src_{id}"),
            source_title: format!("Source {id}"),
            location: "chunk 1".to_string(),
            excerpt: format!("excerpt for {id}"),
            support_strength: "source".to_string(),
            ..ConversationCitation::default()
        }
    }

    /// Ledger that has registered `citation_count` citations across
    /// `query_calls` queries (all in the first call; the rest are zero-hit).
    fn ledger_with(query_calls: u32, citation_count: usize) -> GroundingLedger {
        let mut ledger = GroundingLedger::default();
        if query_calls == 0 {
            return ledger;
        }
        let citations: Vec<ConversationCitation> = (1..=citation_count)
            .map(|index| test_citation(&format!("kc_src_{index}")))
            .collect();
        ledger.record_query(&citations.iter().collect::<Vec<_>>());
        for _ in 1..query_calls {
            ledger.record_query(&[]);
        }
        ledger
    }

    fn fail_reasons(answer: &str, ledger: &GroundingLedger) -> Vec<String> {
        match verify_grounded_answer(answer, ledger) {
            GroundingVerdict::Fail { reasons } => reasons,
            GroundingVerdict::Pass => panic!("expected {answer:?} to fail"),
        }
    }

    #[test]
    fn registry_assigns_stable_numbers_across_queries() {
        let mut ledger = GroundingLedger::default();
        let a = test_citation("kc_a");
        let b = test_citation("kc_b");
        let c = test_citation("kc_c");

        assert_eq!(ledger.record_query(&[&a, &b]), vec![1, 2]);
        assert_eq!(ledger.record_query(&[]), Vec::<usize>::new());
        // b keeps its number from the first query; c gets the next slot.
        assert_eq!(ledger.record_query(&[&b, &c]), vec![2, 3]);

        assert_eq!(ledger.grounded_query_calls, 3);
        assert_eq!(ledger.citation_count(), 3);
    }

    #[test]
    fn cited_records_resolve_markers_in_first_mention_order() {
        let mut ledger = GroundingLedger::default();
        let a = test_citation("kc_a");
        let b = test_citation("kc_b");
        let c = test_citation("kc_c");
        ledger.record_query(&[&a, &b, &c]);

        let records = ledger.cited_records("Later fact [3]. Earlier fact [1] again [3].");
        assert_eq!(
            records
                .iter()
                .map(|record| (record.number, record.evidence.id.as_str()))
                .collect::<Vec<_>>(),
            vec![(3, "kc_c"), (1, "kc_a")]
        );
        // Out-of-registry markers are skipped, not invented.
        assert!(ledger.cited_records("Unknown [9].").is_empty());
    }

    #[test]
    fn renumber_rewrites_markers_densely_and_keeps_unknowns() {
        let mapping: HashMap<usize, usize> = [(3, 1), (1, 2)].into_iter().collect();
        assert_eq!(
            renumber_citation_markers("Later [3]. Earlier [1] again [3].", &mapping),
            "Later [1]. Earlier [2] again [1]."
        );
        assert_eq!(
            renumber_citation_markers("Grouped [1, 3] and unknown [9].", &mapping),
            "Grouped [2, 1] and unknown [9]."
        );
        assert_eq!(
            renumber_citation_markers("No markers here.", &mapping),
            "No markers here."
        );
    }

    #[test]
    fn cited_answer_backed_by_retrieval_passes() {
        let ledger = ledger_with(1, 3);
        assert_eq!(
            verify_grounded_answer("The notice period is ten days [1][3].", &ledger),
            GroundingVerdict::Pass
        );
    }

    #[test]
    fn refusals_and_clarifications_pass_without_retrieval() {
        let ledger = ledger_with(0, 0);
        for answer in [
            "Not found in sources.",
            "The sources don't cover this.",
            "The sources do not cover quarterly figures.",
            "Which fiscal year do you mean?",
        ] {
            assert_eq!(
                verify_grounded_answer(answer, &ledger),
                GroundingVerdict::Pass,
                "expected {answer:?} to pass"
            );
        }
    }

    #[test]
    fn answer_without_any_retrieval_fails() {
        let ledger = ledger_with(0, 0);
        let reasons = fail_reasons("Revenue rose 12% year over year [1].", &ledger);
        assert!(reasons
            .iter()
            .any(|r| r.contains("without a source retrieval")));
    }

    #[test]
    fn answer_without_citation_markers_fails() {
        let ledger = ledger_with(2, 4);
        let reasons = fail_reasons("Revenue rose 12% year over year.", &ledger);
        assert_eq!(reasons.len(), 1);
        assert!(reasons[0].contains("no [n] citation markers"));
    }

    #[test]
    fn marker_beyond_the_registry_fails() {
        let ledger = ledger_with(2, 3);
        let reasons = fail_reasons("Revenue rose 12% [4].", &ledger);
        assert!(reasons[0].contains("[4]"));
        assert!(reasons[0].contains("[1]..[3]"));
    }

    #[test]
    fn markers_within_the_registry_pass_across_queries() {
        let mut ledger = GroundingLedger::default();
        let a = test_citation("kc_a");
        let b = test_citation("kc_b");
        let c = test_citation("kc_c");
        ledger.record_query(&[&a, &b]);
        ledger.record_query(&[&c]);
        assert_eq!(
            verify_grounded_answer("First fact [2]. Second fact [3].", &ledger),
            GroundingVerdict::Pass
        );
    }

    #[test]
    fn raw_internal_citation_id_fails() {
        let ledger = ledger_with(1, 2);
        let reasons = fail_reasons("Revenue rose 12% [kc_abc123] [1].", &ledger);
        assert!(reasons.iter().any(|r| r.contains("internal citation id")));
    }

    #[test]
    fn multiple_failures_are_all_reported() {
        let ledger = ledger_with(0, 0);
        let reasons = fail_reasons("Revenue rose. See kc_abc123.", &ledger);
        assert_eq!(reasons.len(), 3);
        let reminder = revision_reminder(&reasons);
        assert!(reminder.starts_with("<system_reminder>"));
        assert!(reminder.ends_with("</system_reminder>"));
        for reason in &reasons {
            assert!(reminder.contains(reason.as_str()));
        }
    }

    #[test]
    fn display_citation_numbers_parses_grouped_markers() {
        assert_eq!(
            display_citation_numbers("See [1] and [2, 3]."),
            vec![1, 2, 3]
        );
        assert_eq!(display_citation_numbers("[4; 5]"), vec![4, 5]);
        assert!(display_citation_numbers("no markers here").is_empty());
    }

    #[test]
    fn raw_citation_id_detection_matches_tokens_only() {
        assert!(contains_raw_citation_id("see kc_one for details"));
        assert!(!contains_raw_citation_id("the kcal count is fine"));
    }
}
