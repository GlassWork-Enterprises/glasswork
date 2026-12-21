use std::collections::HashSet;

use super::gr_text::{
    compact, normalize_search_text, score_terms, score_text_exact, tokenize_exact,
};
use super::gr_types::{ConversationCitation, GrClaim, GrContradiction};

pub(crate) fn detect_contradictions(
    citations: &[ConversationCitation],
    query: &str,
) -> Vec<GrContradiction> {
    let topic_terms = contradiction_topic_terms(query, citations);
    let mut contradictions = Vec::new();

    for (left_index, left) in citations.iter().enumerate() {
        for right in citations.iter().skip(left_index + 1) {
            if left.source_id == right.source_id {
                continue;
            }
            let left_polarity = contradiction_polarity(&left.excerpt);
            let right_polarity = contradiction_polarity(&right.excerpt);
            if !left_polarity.contradicts(right_polarity) {
                continue;
            }
            if !contradiction_topic_overlap(&topic_terms, left, right) {
                continue;
            }

            let topic = if query.trim().is_empty() {
                shared_topic_label(left, right)
            } else {
                compact(query, 90)
            };
            let confidence = contradiction_confidence(&topic_terms, left, right);
            contradictions.push(GrContradiction {
                id: format!("kcontra_{}_{}", left.id, right.id),
                topic,
                summary: format!(
                    "{} says {} while {} says {}; review the cited passages before using this claim.",
                    left.source_title,
                    left_polarity.label(),
                    right.source_title,
                    right_polarity.label()
                ),
                source_a_id: left.source_id.clone(),
                source_a_title: left.source_title.clone(),
                citation_a_id: left.id.clone(),
                evidence_a: left.excerpt.clone(),
                source_b_id: right.source_id.clone(),
                source_b_title: right.source_title.clone(),
                citation_b_id: right.id.clone(),
                evidence_b: right.excerpt.clone(),
                confidence,
                status: "needs_review".to_string(),
            });
        }
    }

    contradictions.into_iter().take(6).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContradictionPolarity {
    Positive,
    Negative,
    Increase,
    Decrease,
    Required,
    Optional,
    Unknown,
}

impl ContradictionPolarity {
    fn contradicts(self, other: Self) -> bool {
        matches!(
            (self, other),
            (Self::Positive, Self::Negative)
                | (Self::Negative, Self::Positive)
                | (Self::Increase, Self::Decrease)
                | (Self::Decrease, Self::Increase)
                | (Self::Required, Self::Optional)
                | (Self::Optional, Self::Required)
        )
    }

    fn label(self) -> &'static str {
        match self {
            Self::Positive => "the item is allowed, supported, included, or confirmed",
            Self::Negative => "the item is denied, blocked, excluded, or unsupported",
            Self::Increase => "the metric increases or improves",
            Self::Decrease => "the metric decreases or weakens",
            Self::Required => "the item is required or mandatory",
            Self::Optional => "the item is optional or not required",
            Self::Unknown => "the evidence is unclear",
        }
    }
}

fn contradiction_polarity(text: &str) -> ContradictionPolarity {
    let normalized = format!(" {} ", normalize_search_text(text));
    let contains_any = |terms: &[&str]| {
        terms
            .iter()
            .any(|term| normalized.contains(&format!(" {term} ")))
    };

    if contains_any(&[
        "optional",
        "not required",
        "unrequired",
        "unnecessary",
        "may",
        "can choose",
        "discretionary",
    ]) {
        return ContradictionPolarity::Optional;
    }
    if contains_any(&[
        "required",
        "requires",
        "requirement",
        "mandatory",
        "must",
        "shall",
        "needed",
        "necessary",
    ]) {
        return ContradictionPolarity::Required;
    }
    if contains_any(&[
        "not",
        "no",
        "cannot",
        "cant",
        "blocked",
        "never",
        "prohibit",
        "prohibits",
        "prohibited",
        "disallow",
        "disallowed",
        "barred",
        "excluded",
        "exclude",
        "forbidden",
        "rejected",
        "reject",
        "denied",
        "declined",
        "negative",
        "opposes",
        "oppose",
    ]) {
        return ContradictionPolarity::Negative;
    }
    if contains_any(&[
        "decrease",
        "decreased",
        "decline",
        "declined",
        "lower",
        "fell",
        "fall",
        "down",
        "reduced",
        "weaker",
        "drop",
        "dropped",
        "less",
        "worse",
        "deteriorated",
    ]) {
        return ContradictionPolarity::Decrease;
    }
    if contains_any(&[
        "increase",
        "increased",
        "rise",
        "rose",
        "higher",
        "grew",
        "growth",
        "up",
        "expanded",
        "stronger",
        "gain",
        "gained",
        "more",
        "better",
        "improved",
    ]) {
        return ContradictionPolarity::Increase;
    }
    if contains_any(&[
        "yes",
        "can",
        "allow",
        "allowed",
        "permitted",
        "permit",
        "positive",
        "supports",
        "support",
        "approved",
        "accepted",
        "include",
        "included",
        "confirmed",
    ]) {
        return ContradictionPolarity::Positive;
    }
    ContradictionPolarity::Unknown
}

fn contradiction_confidence(
    topic_terms: &[String],
    left: &ConversationCitation,
    right: &ConversationCitation,
) -> f32 {
    let mut confidence: f32 = 0.64;
    let left_terms = tokenize_exact(&left.excerpt);
    let right_terms = tokenize_exact(&right.excerpt);
    let left_hits = score_terms(topic_terms, &left_terms);
    let right_hits = score_terms(topic_terms, &right_terms);
    if left_hits >= 0.5 && right_hits >= 0.5 {
        confidence += 0.08;
    }
    if left.support_strength == "strong" {
        confidence += 0.04;
    }
    if right.support_strength == "strong" {
        confidence += 0.04;
    }
    confidence.min(0.86)
}

fn contradiction_topic_terms(query: &str, citations: &[ConversationCitation]) -> Vec<String> {
    let query_terms = tokenize_exact(query)
        .into_iter()
        .filter(|term| term.len() > 3)
        .take(6)
        .collect::<Vec<_>>();
    if !query_terms.is_empty() {
        return query_terms;
    }

    citations
        .iter()
        .flat_map(|citation| {
            tokenize_exact(&format!("{} {}", citation.source_title, citation.excerpt))
        })
        .filter(|term| term.len() > 4)
        .take(10)
        .collect()
}

fn contradiction_topic_overlap(
    topic_terms: &[String],
    left: &ConversationCitation,
    right: &ConversationCitation,
) -> bool {
    if topic_terms.is_empty() {
        return score_text_exact(&tokenize_exact(&left.excerpt), &right.excerpt) > 0.1;
    }
    let left_terms = tokenize_exact(&left.excerpt);
    let right_terms = tokenize_exact(&right.excerpt);
    let left_hits = score_terms(topic_terms, &left_terms);
    let right_hits = score_terms(topic_terms, &right_terms);
    left_hits > 0.0 && right_hits > 0.0
}

fn shared_topic_label(left: &ConversationCitation, right: &ConversationCitation) -> String {
    let right_terms: HashSet<String> = tokenize_exact(&right.excerpt).into_iter().collect();
    let shared = tokenize_exact(&left.excerpt)
        .into_iter()
        .filter(|term| term.len() > 4 && right_terms.contains(term))
        .take(4)
        .collect::<Vec<_>>();
    if shared.is_empty() {
        "Cross-source evidence".to_string()
    } else {
        shared.join(" ")
    }
}

pub(crate) fn build_claims(citations: &[ConversationCitation], query: &str) -> Vec<GrClaim> {
    let mut claims: Vec<GrClaim> = citations
        .iter()
        .take(5)
        .map(|citation| GrClaim {
            id: format!("kclaim_{}", citation.id),
            title: if query.trim().is_empty() {
                compact(&citation.source_title, 80)
            } else {
                compact(query, 80)
            },
            text: citation.excerpt.clone(),
            citation_ids: vec![citation.id.clone()],
            confidence: 0.72,
            missing_evidence: Vec::new(),
            agreeing_citation_ids: Vec::new(),
            disagreeing_citation_ids: Vec::new(),
        })
        .collect();

    // Annotate each claim with other citations that agree or disagree.
    // Heuristic: shared significant token overlap on the excerpt indicates
    // alignment; opposite polarity (one negates a key term) indicates
    // disagreement. Cheap proxy that works for v1 without an LLM call.
    let claim_lookup: Vec<(String, Vec<String>, bool)> = claims
        .iter()
        .map(|c| {
            let tokens = significant_terms(&c.text);
            let polarity = polarity_from_text(&c.text);
            (c.id.clone(), tokens, polarity)
        })
        .collect();

    for claim in claims.iter_mut() {
        let (claim_terms, claim_polarity) =
            match claim_lookup.iter().find(|(id, _, _)| id == &claim.id) {
                Some((_, t, p)) => (t.clone(), *p),
                None => continue,
            };
        for citation in citations {
            if claim.citation_ids.contains(&citation.id) {
                continue;
            }
            let cit_terms = significant_terms(&citation.excerpt);
            let overlap = claim_terms.iter().filter(|t| cit_terms.contains(t)).count();
            if overlap < 3 {
                continue;
            }
            let cit_polarity = polarity_from_text(&citation.excerpt);
            if cit_polarity == claim_polarity {
                claim.agreeing_citation_ids.push(citation.id.clone());
            } else {
                claim.disagreeing_citation_ids.push(citation.id.clone());
            }
        }
        if !claim.agreeing_citation_ids.is_empty() {
            claim.confidence = (claim.confidence + 0.1).min(0.95);
        }
        if !claim.disagreeing_citation_ids.is_empty() {
            claim.confidence = (claim.confidence - 0.15).max(0.3);
        }
    }

    claims
}

fn significant_terms(text: &str) -> Vec<String> {
    let lower = text.to_lowercase();
    let stop = NEGATION_FREE_STOPWORDS;
    let mut seen = std::collections::HashSet::new();
    lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() >= 4 && !stop.contains(w))
        .filter(|w| seen.insert(w.to_string()))
        .map(|w| w.to_string())
        .collect()
}

fn polarity_from_text(text: &str) -> bool {
    let lower = text.to_lowercase();
    let negations = [
        " not ",
        " no ",
        " never ",
        " unable ",
        " cannot ",
        " doesn't ",
        " didn't ",
        " won't ",
        " isn't ",
        " aren't ",
        " hasn't ",
        " haven't ",
        "decline",
        "refuse",
        "fail",
        "false",
        "wrong",
    ];
    !negations.iter().any(|n| lower.contains(n))
}

const NEGATION_FREE_STOPWORDS: &[&str] = &[
    "this", "that", "with", "from", "have", "they", "been", "were", "their", "which", "would",
    "could", "should", "about", "where", "after", "before", "while", "those", "these", "more",
    "most", "into", "than", "then", "some", "only", "also", "very", "just", "such", "what", "when",
];
