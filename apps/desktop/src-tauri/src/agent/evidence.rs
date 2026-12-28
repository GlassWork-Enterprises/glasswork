//! Run-scoped evidence and citation registry shared by every agent profile.
//!
//! Evidence-producing tools register immutable passages here when they return
//! them to the model. The registry owns stable display numbers across tool
//! calls and resolves final `[n]` markers back to the exact captured records.
//! Grounded Research layers stricter answer validation on this same registry;
//! other profiles use it for provenance without inheriting a sources-only
//! contract.

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::ops::Range;

pub(crate) const MAX_CAPTURED_PASSAGE_CHARS: usize = 120_000;
const MAX_EXCERPT_CHARS: usize = 900;
pub(crate) const NUMERIC_CELL_EVIDENCE_KEY: &str = "numericCellEvidence";
pub(crate) const VERIFIED_NUMERIC_CELL_CLAIM_KEY: &str = "numericCellClaimVerified";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceRecord {
    pub id: String,
    pub source_id: String,
    pub source_title: String,
    pub location: String,
    pub source_type: String,
    #[serde(default)]
    pub anchor_kind: Option<String>,
    #[serde(default)]
    pub anchor_label: Option<String>,
    #[serde(default)]
    pub page_number: Option<i64>,
    #[serde(default)]
    pub slide_number: Option<i64>,
    #[serde(default)]
    pub timecode_start_seconds: Option<f32>,
    #[serde(default)]
    pub timecode_end_seconds: Option<f32>,
    #[serde(default)]
    pub bbox: Option<[f32; 4]>,
    #[serde(default)]
    pub source_offset_start: Option<i64>,
    #[serde(default)]
    pub source_offset_end: Option<i64>,
    pub excerpt: String,
    pub support_strength: String,
    /// Immutable text captured when the tool ran. It is deliberately separate
    /// from the mutable source reference so historical citations cannot drift
    /// when a web page, connector object, or local document later changes.
    pub passage_text: String,
    #[serde(default = "empty_object")]
    pub metadata: Value,
}

fn empty_object() -> Value {
    json!({})
}

impl EvidenceRecord {
    pub fn captured(
        source_type: &str,
        source_title: impl Into<String>,
        location: impl Into<String>,
        passage_text: impl Into<String>,
        focus: Option<&str>,
        metadata: Value,
    ) -> Option<Self> {
        let source_title = source_title.into();
        let location = location.into();
        let passage_text = truncate_chars(&passage_text.into(), MAX_CAPTURED_PASSAGE_CHARS);
        if passage_text.trim().is_empty() || location.trim().is_empty() {
            return None;
        }
        let source_id = stable_digest(&format!("{source_type}:{location}"));
        let snapshot_hash = stable_digest(&passage_text);
        let anchor = resolve_evidence_anchor(&passage_text, focus.unwrap_or(""));
        let mut metadata = metadata.as_object().cloned().unwrap_or_default();
        metadata
            .entry("capturedAt".to_string())
            .or_insert_with(|| Value::String(Utc::now().to_rfc3339()));
        metadata
            .entry("sourceType".to_string())
            .or_insert_with(|| Value::String(source_type.to_string()));
        metadata.insert(
            "snapshotHash".to_string(),
            Value::String(snapshot_hash.clone()),
        );
        Some(Self {
            id: format!(
                "ev_{}",
                stable_digest(&format!("{source_type}:{location}:{snapshot_hash}"))
            ),
            source_id,
            source_title,
            location,
            source_type: source_type.to_string(),
            excerpt: anchor.excerpt,
            support_strength: "source".to_string(),
            passage_text,
            source_offset_start: Some(anchor.source_offset_start),
            source_offset_end: Some(anchor.source_offset_end),
            metadata: Value::Object(metadata),
            ..Self::default()
        })
    }

    pub fn from_gr(
        citation: &crate::storage::gr::ConversationCitation,
        passage_text: Option<&str>,
    ) -> Self {
        let passage = passage_text
            .filter(|value| !value.trim().is_empty())
            .or_else(|| {
                citation
                    .passage_text
                    .as_deref()
                    .filter(|value| !value.trim().is_empty())
            })
            .unwrap_or(&citation.excerpt);
        let mut record = Self::captured(
            "gr",
            citation.source_title.clone(),
            citation.location.clone(),
            passage,
            Some(&citation.excerpt),
            json!({ "originalCitationId": citation.id, "originalCitationPassageText": citation.passage_text.as_deref().map(|text|truncate_chars(text,MAX_CAPTURED_PASSAGE_CHARS)), "originalCitationPassageTruncated": citation.passage_text.as_deref().is_some_and(|text|text.chars().count()>MAX_CAPTURED_PASSAGE_CHARS), "passageMetadata": citation.passage_metadata }),
        )
        .unwrap_or_default();
        record.id = citation.id.clone();
        record.source_id = citation.source_id.clone();
        record.anchor_kind = citation.anchor_kind.clone();
        record.anchor_label = citation.anchor_label.clone();
        record.page_number = citation.page_number;
        record.slide_number = citation.slide_number;
        record.timecode_start_seconds = citation.timecode_start_seconds;
        record.timecode_end_seconds = citation.timecode_end_seconds;
        record.bbox = citation.bbox;
        record.excerpt = citation.excerpt.clone();
        record.support_strength = citation.support_strength.clone();
        record
    }

    pub(crate) fn resolve_for_claim(mut self, claim: Option<&str>) -> Option<Self> {
        if let Some(claim) = claim.filter(|value| !value.trim().is_empty()) {
            if let Some(metadata) = self.metadata.as_object_mut() {
                metadata.remove(VERIFIED_NUMERIC_CELL_CLAIM_KEY);
            }
            let cell_anchor = if self.source_type == "spreadsheet" {
                if let Some(captured) = self.metadata.get(NUMERIC_CELL_EVIDENCE_KEY) {
                    use super::numeric_cell_claim::{assess, CapturedCell, CellClaimSupport};
                    let cells: Vec<CapturedCell> = serde_json::from_value(captured.clone()).ok()?;
                    match assess(claim, &cells) {
                        CellClaimSupport::Supported(index) => {
                            let cell = &cells[index];
                            let quote = self
                                .passage_text
                                .chars()
                                .skip(usize::try_from(cell.start).ok()?)
                                .take(usize::try_from(cell.end.checked_sub(cell.start)?).ok()?)
                                .collect::<String>();
                            if quote != cell.quote {
                                return None;
                            }
                            self.anchor_kind = Some("spreadsheet_cell".to_string());
                            self.anchor_label = Some(format!("{}!{}", cell.sheet, cell.cell));
                            if let Some(metadata) = self.metadata.as_object_mut() {
                                metadata.insert(
                                    VERIFIED_NUMERIC_CELL_CLAIM_KEY.to_string(),
                                    Value::Bool(true),
                                );
                                metadata.insert(
                                    "sheetName".to_string(),
                                    Value::String(cell.sheet.clone()),
                                );
                                metadata.insert(
                                    "cellRef".to_string(),
                                    Value::String(cell.cell.clone()),
                                );
                            }
                            Some(EvidenceAnchor {
                                excerpt: cell.quote.clone(),
                                source_offset_start: cell.start,
                                source_offset_end: cell.end,
                            })
                        }
                        CellClaimSupport::Contradicted | CellClaimSupport::Uncertain => {
                            return None
                        }
                        CellClaimSupport::NotApplicable => None,
                    }
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(anchor) =
                cell_anchor.or_else(|| resolve_supported_evidence_anchor(&self.passage_text, claim))
            {
                self.excerpt = anchor.excerpt;
                self.source_offset_start = Some(anchor.source_offset_start);
                self.source_offset_end = Some(anchor.source_offset_end);
            } else if self.source_type != "gr"
                || super::financial_citation::ClaimAmounts::new(claim).is_explicit()
            {
                return None;
            }
            if let Some(metadata) = self.metadata.as_object_mut() {
                metadata.insert("claimText".to_string(), Value::String(claim.to_string()));
            }
        }
        Some(self)
    }

    fn resolve_for_occurrence(mut self, claim: &str) -> Option<Self> {
        let registry_evidence_id = self.id.clone();
        self = self.resolve_for_claim(Some(claim))?;
        if let Some(metadata) = self.metadata.as_object_mut() {
            metadata
                .entry("registryEvidenceId".to_string())
                .or_insert_with(|| Value::String(registry_evidence_id.clone()));
        }
        self.id = format!(
            "ev_anchor_{}",
            stable_digest(&format!(
                "{}:{}:{}",
                registry_evidence_id,
                self.source_offset_start.unwrap_or_default(),
                self.source_offset_end.unwrap_or_default()
            ))
        );
        Some(self)
    }
}

#[derive(Debug, Clone)]
pub struct RegisteredEvidence {
    pub number: usize,
    pub evidence: EvidenceRecord,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnresolvedCitation {
    pub marker: String,
    pub claim: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ResolvedCitedAnswer {
    pub answer: String,
    pub citations: Vec<RegisteredEvidence>,
    /// Detached evidence references removed because their source was absent
    /// or could not support the claim. Code notation and uncited footnotes
    /// in a run with no evidence are not counted.
    pub unresolved_citations: usize,
    pub unresolved_citation_details: Vec<UnresolvedCitation>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedAnswerAnchor {
    pub kind: String,
    pub reference: String,
    pub raw: String,
    pub start: usize,
    pub end: usize,
}

/// A reference may open with the workbook it means, as Excel writes it:
/// `[Budget.xlsx]Sheet1!B4`. A file name may hold a single `]`, never two
/// together. `ANSWER_ANCHOR_SOURCE` in citations.ts repeats this pattern;
/// `fixtures/spreadsheet/workbook_answer_anchors.json` locks the two.
pub fn parse_answer_anchors(answer: &str) -> Vec<ParsedAnswerAnchor> {
    static PATTERN: once_cell::sync::Lazy<regex::Regex> = once_cell::sync::Lazy::new(|| {
        regex::Regex::new(
            r"\[\[(cell|range|val|name|assumption|batch):((?:'?\[(?:[^\]\r\n]|\][^\]\r\n])+?\])?[^\]\r\n]+?)\]\]",
        )
        .expect("answer anchor regex")
    });
    PATTERN
        .captures_iter(answer)
        .filter_map(|capture| {
            let whole = capture.get(0)?;
            let reference = capture.get(2)?.as_str().trim();
            (!reference.is_empty()).then(|| ParsedAnswerAnchor {
                kind: capture.get(1).expect("kind capture").as_str().to_string(),
                reference: reference.to_string(),
                raw: whole.as_str().to_string(),
                start: whole.start(),
                end: whole.end(),
            })
        })
        .collect()
}

/// Split `[Budget.xlsx]Sheet1!B4` into the workbook it names and the reference
/// inside it. Excel quotes both together when either needs it
/// (`'[Bob''s plan.xlsx]P&L'!B4`). No sheet or name can hold a bracket, so the
/// last one closes the workbook.
pub fn split_anchor_workbook(reference: &str) -> (Option<String>, String) {
    let unquoted = reference
        .strip_prefix('\'')
        .map(|rest| rest.replace("''", "'"));
    let text = unquoted.as_deref().unwrap_or(reference);
    match text
        .strip_prefix('[')
        .and_then(|rest| rest.rsplit_once(']'))
    {
        Some((workbook, inner)) => (Some(workbook.trim().to_string()), inner.to_string()),
        None => (None, reference.to_string()),
    }
}

#[derive(Debug, Default)]
pub struct EvidenceRegistry {
    /// Successful first-class retrieval calls. Grounded Research requires at
    /// least one; query_gr_book and bound spreadsheet_model_query calls count,
    /// while general evidence-producing tools do not increment this counter.
    pub grounded_query_calls: u32,
    evidence: Vec<EvidenceRecord>,
    numbers_by_id: HashMap<String, usize>,
}

impl EvidenceRegistry {
    pub fn register(&mut self, shown: &[EvidenceRecord]) -> Vec<usize> {
        shown
            .iter()
            .map(|record| self.register_one(record))
            .collect()
    }

    pub fn record_grounded_query(&mut self, shown: &[EvidenceRecord]) -> Vec<usize> {
        self.grounded_query_calls += 1;
        self.register(shown)
    }

    /// Compatibility bridge for the existing GR retrieval adapter. New
    /// evidence-producing tools register `EvidenceRecord` directly.
    pub fn record_query(
        &mut self,
        shown: &[&crate::storage::gr::ConversationCitation],
    ) -> Vec<usize> {
        let records = shown
            .iter()
            .map(|citation| EvidenceRecord::from_gr(citation, None))
            .collect::<Vec<_>>();
        self.record_grounded_query(&records)
    }

    fn register_one(&mut self, record: &EvidenceRecord) -> usize {
        if let Some(&number) = self.numbers_by_id.get(&record.id) {
            return number;
        }
        self.evidence.push(record.clone());
        let number = self.evidence.len();
        self.numbers_by_id.insert(record.id.clone(), number);
        number
    }

    pub fn evidence_count(&self) -> usize {
        self.evidence.len()
    }

    /// Resolve a stable 1-based number shown to the model back to the
    /// immutable host-captured evidence record. Write tools use this instead
    /// of accepting model-copied source metadata, so a value and its
    /// provenance cannot silently drift apart.
    pub fn record_for_number(&self, number: usize) -> Option<EvidenceRecord> {
        number
            .checked_sub(1)
            .and_then(|index| self.evidence.get(index))
            .cloned()
    }

    pub fn citation_count(&self) -> usize {
        self.evidence_count()
    }

    /// Return the immutable evidence captured from the requested source
    /// types in registration order. This supports source-level attribution
    /// for conversational profiles whose answer does not contain inline
    /// markers; strict Grounded Research still resolves claim-level markers.
    pub fn records_for_source_types(&self, source_types: &[&str]) -> Vec<EvidenceRecord> {
        self.evidence
            .iter()
            .filter(|record| source_types.contains(&record.source_type.as_str()))
            .cloned()
            .collect()
    }

    pub fn cited_records(&self, answer: &str) -> Vec<RegisteredEvidence> {
        let mut seen = HashSet::new();
        citation_numbers(answer)
            .into_iter()
            .filter_map(|number| {
                if number == 0 || number > self.evidence.len() || !seen.insert(number) {
                    return None;
                }
                let claim = claim_for_citation(answer, number);
                self.evidence[number - 1]
                    .clone()
                    .resolve_for_claim(claim.as_deref())
                    .map(|evidence| RegisteredEvidence { number, evidence })
            })
            .collect()
    }

    /// Resolve every marker occurrence to one immutable claim-supporting
    /// anchor. Model-facing evidence numbers remain stable during the run,
    /// while the user-facing answer gets a distinct dense number whenever
    /// the same registry record supports a different passage.
    pub fn resolve_cited_answer(&self, answer: &str) -> ResolvedCitedAnswer {
        let pattern = regex::Regex::new(r"\[([0-9][0-9\s,;]*)\]").expect("valid citation regex");
        let mut rewritten = String::with_capacity(answer.len());
        let mut cursor = 0usize;
        let mut citations = Vec::new();
        let mut unresolved_citation_details = Vec::new();
        let mut display_by_anchor: HashMap<(usize, i64, i64), usize> = HashMap::new();
        let code = markdown_code_ranges(answer);

        for matched in pattern.captures_iter(answer) {
            let Some(whole) = matched.get(0) else {
                continue;
            };
            rewritten.push_str(&answer[cursor..whole.start()]);
            // Numeric brackets attached to an identifier (`items[2]`) or
            // inside Markdown code (`let ports = [8080, 3000];`) are code or
            // notation, not evidence markers. Only detached prose markers
            // participate in citation resolution or cleanup.
            if !is_standalone_citation_marker(answer, whole.start(), whole.end())
                || in_ranges(&code, whole.start())
            {
                rewritten.push_str(whole.as_str());
                cursor = whole.end();
                continue;
            }
            let claim = claim_before_marker(answer, whole.start());
            let mut display_numbers = Vec::new();
            let mut recognized_registry_number = false;
            for raw_number in matched[1]
                .split(|ch: char| !ch.is_ascii_digit())
                .filter(|part| !part.is_empty())
            {
                let Ok(registry_number) = raw_number.parse::<usize>() else {
                    continue;
                };
                if registry_number == 0 || registry_number > self.evidence.len() {
                    // Once a run has registered evidence, detached numeric
                    // markers are evidence syntax. Never preserve an
                    // invented/out-of-range marker as unexplained prose.
                    // With no evidence at all, retain it because it may be a
                    // legitimate footnote or other non-citation notation.
                    if self.evidence.is_empty() {
                        display_numbers.push(raw_number.to_string());
                    } else {
                        unresolved_citation_details.push(UnresolvedCitation {
                            marker: format!("[{raw_number}]"),
                            claim: claim.clone(),
                        });
                    }
                    continue;
                }
                recognized_registry_number = true;
                let Some(evidence) = claim.as_deref().and_then(|claim| {
                    self.evidence[registry_number - 1]
                        .clone()
                        .resolve_for_occurrence(claim)
                }) else {
                    unresolved_citation_details.push(UnresolvedCitation {
                        marker: format!("[{raw_number}]"),
                        claim: claim.clone(),
                    });
                    continue;
                };
                let anchor_key = (
                    registry_number,
                    evidence.source_offset_start.unwrap_or_default(),
                    evidence.source_offset_end.unwrap_or_default(),
                );
                let display_number = if let Some(existing) = display_by_anchor.get(&anchor_key) {
                    *existing
                } else {
                    let next = citations.len() + 1;
                    display_by_anchor.insert(anchor_key, next);
                    citations.push(RegisteredEvidence {
                        number: next,
                        evidence,
                    });
                    next
                };
                display_numbers.push(display_number.to_string());
            }
            if display_numbers.is_empty() && !recognized_registry_number && self.evidence.is_empty()
            {
                rewritten.push_str(whole.as_str());
            } else if display_numbers.is_empty() {
                while rewritten.chars().last().is_some_and(char::is_whitespace) {
                    rewritten.pop();
                }
            } else {
                rewritten.push('[');
                rewritten.push_str(&display_numbers.join(", "));
                rewritten.push(']');
            }
            cursor = whole.end();
        }
        rewritten.push_str(&answer[cursor..]);
        ResolvedCitedAnswer {
            answer: rewritten,
            citations,
            unresolved_citations: unresolved_citation_details.len(),
            unresolved_citation_details,
        }
    }
}

/// Byte ranges of Markdown code: fenced blocks (``` or ~~~ lines) and
/// inline backtick spans. Brackets inside them are code, never markers.
fn markdown_code_ranges(value: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut fence: Option<(usize, u8, usize)> = None;
    let mut offset = 0;
    for line in value.split_inclusive('\n') {
        let trimmed = line.trim_start();
        let delimiter = trimmed.as_bytes().first().copied().unwrap_or_default();
        let run = trimmed.bytes().take_while(|&b| b == delimiter).count();
        let is_fence = matches!(delimiter, b'`' | b'~') && run >= 3;
        match fence {
            None if is_fence => fence = Some((offset, delimiter, run)),
            Some((start, open, width))
                if delimiter == open && run >= width && trimmed[run..].trim().is_empty() =>
            {
                ranges.push(start..offset + line.len());
                fence = None;
            }
            None => {
                let mut ticks = line.match_indices('`').peekable();
                let mut runs = Vec::new();
                while let Some((start, _)) = ticks.next() {
                    let mut end = start + 1;
                    while ticks.peek().is_some_and(|(next, _)| *next == end) {
                        ticks.next();
                        end += 1;
                    }
                    runs.push((start, end));
                }
                let mut next_by_width = HashMap::new();
                let mut closing = vec![None; runs.len()];
                for (i, (start, end)) in runs.iter().copied().enumerate().rev() {
                    closing[i] = next_by_width.insert(end - start, i);
                }
                let mut i = 0;
                while i < runs.len() {
                    if let Some(end) = closing[i] {
                        ranges.push(offset + runs[i].0..offset + runs[end].1);
                        i = end + 1;
                    } else {
                        i += 1;
                    }
                }
            }
            Some(_) => {}
        }
        offset += line.len();
    }
    if let Some((start, _, _)) = fence {
        ranges.push(start..value.len());
    }
    ranges
}

fn in_ranges(ranges: &[Range<usize>], position: usize) -> bool {
    ranges.iter().any(|range| range.contains(&position))
}

fn is_standalone_citation_marker(value: &str, start: usize, end: usize) -> bool {
    let attached = |character: char| character.is_ascii_alphanumeric() || character == '_';
    let before = value[..start].chars().next_back();
    let after = value[end..].chars().next();
    !before.is_some_and(attached)
        && before != Some('\\')
        && !after.is_some_and(attached)
        && after != Some('(') // Inline Markdown link label.
}

/// Remove dense display markers whose citation records could not be
/// persisted. This is a last-resort final-answer fallback: identifiers such
/// as `items[2]` and brackets in Markdown code remain untouched, and only
/// numbers in the resolved `[1..=citation_count]` range are removed.
pub fn strip_resolved_citation_markers(value: &str, citation_count: usize) -> String {
    if citation_count == 0 {
        return value.to_string();
    }
    let pattern = regex::Regex::new(r"\[([0-9][0-9\s,;]*)\]").expect("valid citation regex");
    let code = markdown_code_ranges(value);
    let mut rewritten = String::with_capacity(value.len());
    let mut cursor = 0usize;
    for capture in pattern.captures_iter(value) {
        let Some(whole) = capture.get(0) else {
            continue;
        };
        let numbers = capture[1]
            .split(|character: char| !character.is_ascii_digit())
            .filter_map(|part| part.parse::<usize>().ok())
            .collect::<Vec<_>>();
        let remove = !numbers.is_empty()
            && numbers
                .iter()
                .all(|number| *number > 0 && *number <= citation_count)
            && is_standalone_citation_marker(value, whole.start(), whole.end())
            && !in_ranges(&code, whole.start());
        rewritten.push_str(&value[cursor..whole.start()]);
        if remove {
            while rewritten.chars().last().is_some_and(char::is_whitespace) {
                rewritten.pop();
            }
        } else {
            rewritten.push_str(whole.as_str());
        }
        cursor = whole.end();
    }
    rewritten.push_str(&value[cursor..]);
    rewritten
}

pub fn render_registered_evidence(records: &[EvidenceRecord], numbers: &[usize]) -> String {
    if records.is_empty() {
        return String::new();
    }
    let mut lines = vec!["Citeable evidence (numbers are stable for this entire run):".to_string()];
    for (record, number) in records.iter().zip(numbers) {
        lines.push(format!(
            "[{number}] {} — {}\n{}",
            record.source_title,
            record.location,
            record.excerpt.trim()
        ));
    }
    if records.iter().any(|record| {
        record.source_type == "spreadsheet"
            && record.metadata.get(NUMERIC_CELL_EVIDENCE_KEY).is_some()
    }) {
        lines.push(super::numeric_cell_claim::GUIDANCE.to_string());
    }
    lines.join("\n\n")
}

pub fn stable_digest(value: &str) -> String {
    let digest = Sha256::digest(value.as_bytes());
    digest[..12]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceAnchor {
    pub excerpt: String,
    pub source_offset_start: i64,
    pub source_offset_end: i64,
}

#[derive(Debug, Clone, Copy)]
struct EvidenceSpan {
    start: usize,
    end: usize,
    paragraph_end: bool,
}

/// Resolves a claim to one exact immutable passage range. This is the shared
/// anchoring contract for web pages, documents, connectors, and GR chunks.
/// It considers short adjacent prose windows because sources often split one
/// supported claim across sentences, while strongly penalizing tracking and
/// machine-metadata rows that happen to repeat the same keywords.
pub fn resolve_evidence_anchor(text: &str, focus: &str) -> EvidenceAnchor {
    if text.trim().is_empty() {
        return EvidenceAnchor {
            excerpt: String::new(),
            source_offset_start: 0,
            source_offset_end: 0,
        };
    }
    if let Some(anchor) = resolve_supported_evidence_anchor(text, focus) {
        return anchor;
    }
    let spans = evidence_spans(text);
    let focus_terms = content_terms(focus);
    let selected = best_evidence_span(text, &spans, &focus_terms)
        .or_else(|| {
            spans
                .iter()
                .copied()
                .find(|span| !metadata_like(&text[span.start..span.end]))
        })
        .unwrap_or_else(|| trimmed_span(text, 0, text.len()));
    evidence_anchor_from_span(text, selected)
}

/// Return an anchor only when the passage shares enough discriminative terms
/// with the claim to be evidence for it. Final citation resolution uses this
/// fail-closed path so a page title or generic product name cannot turn an
/// unrelated sentence into a citation.
pub fn resolve_supported_evidence_anchor(text: &str, focus: &str) -> Option<EvidenceAnchor> {
    if text.trim().is_empty() {
        return None;
    }
    let spans = evidence_spans(text);
    let focus_terms = content_terms(focus);
    if focus_terms.is_empty() {
        return None;
    }
    let context = super::financial_citation::ClaimAmounts::new(focus);
    let selected = evidence_candidates(&spans)
        .filter_map(|span| supporting_excerpt(text, span, &focus_terms, &context))
        .max_by_key(|span| {
            (
                evidence_span_score(&text[span.start..span.end], &focus_terms),
                std::cmp::Reverse(span.end - span.start),
                std::cmp::Reverse(span.start),
            )
        })?;
    Some(evidence_anchor_from_span(text, selected))
}

fn supporting_excerpt(
    text: &str,
    span: EvidenceSpan,
    focus_terms: &HashSet<String>,
    amounts: &super::financial_citation::ClaimAmounts,
) -> Option<EvidenceSpan> {
    let full = &text[span.start..span.end];
    // Use a whole-word boundary for the bounded suffix; checking the full
    // passage first would let a clipped number masquerade as visible proof.
    let mut offsets = full.char_indices();
    let Some((prefix_end, _)) = offsets.nth(MAX_EXCERPT_CHARS) else {
        return evidence_span_supports(full, focus_terms, amounts).then_some(span);
    };
    let mut starts = full.char_indices().rev();
    let (suffix_start, _) = starts.nth(MAX_EXCERPT_CHARS - 1)?;
    let prefix = &full[..prefix_end];
    let prefix_end = if full[prefix_end..].starts_with(char::is_whitespace) {
        prefix_end
    } else {
        prefix.rfind(char::is_whitespace).unwrap_or(0)
    };
    let suffix_start = if full[..suffix_start].ends_with(char::is_whitespace) {
        suffix_start
    } else {
        full[suffix_start..]
            .find(char::is_whitespace)
            .map_or(full.len(), |offset| suffix_start + offset)
    };
    [
        (span.start, span.start + prefix_end),
        (span.start + suffix_start, span.end),
    ]
    .into_iter()
    .map(|(start, end)| trimmed_span(text, start, end))
    .filter(|trimmed| trimmed.start < trimmed.end)
    .find(|trimmed| evidence_span_supports(&text[trimmed.start..trimmed.end], focus_terms, amounts))
}

fn best_evidence_span(
    text: &str,
    spans: &[EvidenceSpan],
    focus_terms: &HashSet<String>,
) -> Option<EvidenceSpan> {
    evidence_candidates(spans).max_by_key(|span| {
        (
            evidence_span_score(&text[span.start..span.end], focus_terms),
            std::cmp::Reverse(span.end - span.start),
            std::cmp::Reverse(span.start),
        )
    })
}

fn evidence_candidates(spans: &[EvidenceSpan]) -> impl Iterator<Item = EvidenceSpan> + '_ {
    spans.iter().enumerate().flat_map(move |(index, first)| {
        spans[index..]
            .iter()
            .take(3)
            .scan(false, move |closed, last| {
                if *closed {
                    return None;
                }
                *closed = last.paragraph_end;
                Some(EvidenceSpan {
                    start: first.start,
                    end: last.end,
                    paragraph_end: last.paragraph_end,
                })
            })
    })
}

fn evidence_anchor_from_span(text: &str, selected: EvidenceSpan) -> EvidenceAnchor {
    let raw = text[selected.start..selected.end].trim();
    let excerpt = truncate_chars(raw, MAX_EXCERPT_CHARS);
    let excerpt_byte_start = text[selected.start..selected.end]
        .find(raw)
        .map(|offset| selected.start + offset)
        .unwrap_or(selected.start);
    let start = text[..excerpt_byte_start].chars().count() as i64;
    let end = start + excerpt.chars().count() as i64;
    EvidenceAnchor {
        excerpt,
        source_offset_start: start,
        source_offset_end: end,
    }
}

fn evidence_spans(text: &str) -> Vec<EvidenceSpan> {
    let mut spans = Vec::new();
    let mut start = 0usize;
    for (index, ch) in text.char_indices() {
        let decimal_point = ch == '.'
            && index > 0
            && text.as_bytes()[index - 1].is_ascii_digit()
            && text
                .as_bytes()
                .get(index + 1)
                .is_some_and(u8::is_ascii_digit);
        if matches!(ch, '.' | '!' | '?' | '\n') && !decimal_point {
            let end = index + ch.len_utf8();
            let span = trimmed_span(text, start, end);
            if span.end > span.start {
                spans.push(EvidenceSpan {
                    paragraph_end: ch == '\n',
                    ..span
                });
            }
            if ch == '\n' {
                if let Some(previous) = spans.last_mut() {
                    previous.paragraph_end = true;
                }
            }
            start = end;
        }
    }
    let tail = trimmed_span(text, start, text.len());
    if tail.end > tail.start {
        spans.push(tail);
    }
    spans
}

fn trimmed_span(text: &str, start: usize, end: usize) -> EvidenceSpan {
    let slice = &text[start..end];
    let leading = slice.len() - slice.trim_start().len();
    let trailing = slice.len() - slice.trim_end().len();
    EvidenceSpan {
        start: start + leading,
        end: end.saturating_sub(trailing),
        paragraph_end: false,
    }
}

fn evidence_span_score(candidate: &str, focus_terms: &HashSet<String>) -> i64 {
    let terms = content_terms(candidate);
    let overlap = focus_terms
        .iter()
        .filter(|term| terms.contains(*term))
        .map(|term| {
            if !is_number_term(term) {
                1
            } else if term.len() >= 4 {
                3
            } else if term.len() >= 2 {
                2
            } else {
                0
            }
        })
        .sum::<i64>();
    let prose_bonus = if metadata_like(candidate) { -1_000 } else { 40 };
    let excess_terms = terms
        .len()
        .saturating_sub(focus_terms.len().saturating_mul(3)) as i64;
    overlap * 100 + prose_bonus - excess_terms.min(80)
}

fn evidence_span_supports(
    candidate: &str,
    focus_terms: &HashSet<String>,
    amounts: &super::financial_citation::ClaimAmounts,
) -> bool {
    if metadata_like(candidate) {
        return false;
    }
    if !amounts.matches(candidate) {
        return false;
    }
    let normalized_candidate = amounts.metric_context(candidate);
    let normalized_focus = amounts.focus_without_amounts();
    let monetary_focus;
    let focus_terms = if let Some(focus) = normalized_focus {
        monetary_focus = content_terms(&focus);
        &monetary_focus
    } else {
        focus_terms
    };
    let terms = content_terms(&normalized_candidate);
    if amounts.is_explicit()
        && focus_terms.iter().any(|term| {
            // Allow common prose framing around an otherwise exact metric.
            !matches!(
                term.as_str(),
                "annual"
                    | "fiscal"
                    | "reported"
                    | "reached"
                    | "total"
                    | "amounted"
                    | "stood"
                    | "dollars"
                    | "were"
            ) && !terms.contains(term)
        })
    {
        return false;
    }
    // A cell coordinate identifies a precise location; give it more weight
    // than a generic prose word, without waiving exact value/location checks.
    let overlap = focus_terms
        .intersection(&terms)
        .map(|term| if is_cell_reference(term) { 2 } else { 1 })
        .sum::<usize>();
    // Two generic shared words are not enough to support a detailed claim.
    // Scale the floor with claim specificity, while capping it so legitimate
    // paraphrases are not forced to repeat the model's exact vocabulary.
    let required = match focus_terms.len() {
        0 => return false,
        1 | 2 => 1,
        3..=5 => 2,
        6..=8 => 3,
        _ => 4,
    };
    // Numbers and cell coordinates are discriminative evidence, not generic
    // vocabulary. Lexical overlap must never excuse a different value or cell.
    let exact_terms_match = focus_terms
        .iter()
        .filter(|term| is_number_term(term) || is_cell_reference(term))
        .all(|term| terms.contains(term));
    overlap >= required && exact_terms_match
}

fn metadata_like(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    const MARKERS: [&str; 10] = [
        "site_attribute",
        "wiki_topics=",
        "contentmeta.",
        "normalizedtags.",
        "admeta.",
        "contenti13n.",
        "jarvis_allow_list",
        "ctopid=",
        "spaceid:",
        "hashtag=",
    ];
    if MARKERS.iter().any(|marker| lower.contains(marker)) {
        return true;
    }
    let syntax = value
        .chars()
        .filter(|character| matches!(character, '=' | '_' | '{' | '}' | '[' | ']' | '"'))
        .count();
    value.contains('=') && syntax * 12 > value.chars().count().max(1)
}

fn is_cell_reference(term: &str) -> bool {
    let letters = term.bytes().take_while(u8::is_ascii_alphabetic).count();
    (1..=3).contains(&letters)
        && term.len() > letters
        && term.as_bytes()[letters] != b'0'
        && term.as_bytes()[letters..].iter().all(u8::is_ascii_digit)
}

fn content_terms(value: &str) -> HashSet<String> {
    const STOPWORDS: [&str; 18] = [
        "about", "after", "before", "from", "have", "into", "more", "should", "than", "that",
        "their", "there", "these", "this", "when", "where", "which", "with",
    ];
    let lower = value.to_ascii_lowercase();
    TERM.find_iter(&lower)
        .filter_map(|found| {
            let term = found.as_str();
            if term.starts_with(|ch: char| ch.is_ascii_digit()) {
                return number_term(&lower, found.start(), found.end());
            }
            ((term.len() > 3 || is_cell_reference(term)) && !STOPWORDS.contains(&term))
                .then(|| term.to_string())
        })
        .collect()
}

/// A word, or a whole number with its thousands separators and decimals:
/// "12.3" is one term, never the loose digits 12 and 3.
static TERM: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r"[a-z][a-z0-9]*|(?:[0-9]{1,3}(?:,[0-9]{3})+|[0-9]+)(?:\.[0-9]+)?")
        .expect("valid term regex")
});

/// The canonical spelling of the number at `start..end`: no separators or
/// trailing zeros, and a leading `-` for a minus sign or accounting
/// parentheses. A hyphen inside a range ("2025-2026", "5%-6%") is no sign.
fn number_term(text: &str, start: usize, end: usize) -> Option<String> {
    let number = text[start..end]
        .replace(',', "")
        .parse::<rust_decimal::Decimal>()
        .ok()?
        .normalize();
    let before = text[..start].trim_end_matches('$');
    let after = text[end..].trim_start_matches('%');
    let minus = before.strip_suffix(['-', '−']).is_some_and(|rest| {
        rest.is_empty() || rest.ends_with(|ch: char| ch.is_whitespace() || ch == '(')
    });
    let parenthesized = before.ends_with('(') && after.starts_with(')');
    Some(if (minus || parenthesized) && !number.is_zero() {
        format!("-{number}")
    } else {
        number.to_string()
    })
}

fn is_number_term(term: &str) -> bool {
    term.starts_with(|ch: char| ch.is_ascii_digit() || ch == '-')
}

fn claim_for_citation(answer: &str, number: usize) -> Option<String> {
    let pattern = regex::Regex::new(r"\[([0-9][0-9\s,;]*)\]").expect("valid citation regex");
    for matched in pattern.captures_iter(answer) {
        let contains_number = matched
            .get(1)
            .map(|content| {
                content
                    .as_str()
                    .split(|ch: char| !ch.is_ascii_digit())
                    .filter_map(|part| part.parse::<usize>().ok())
                    .any(|candidate| candidate == number)
            })
            .unwrap_or(false);
        if !contains_number {
            continue;
        }
        return claim_before_marker(answer, matched.get(0)?.start());
    }
    None
}

fn claim_before_marker(answer: &str, marker_start: usize) -> Option<String> {
    let prefix = &answer[..marker_start];
    let (previous, line) = prefix.rsplit_once('\n').unwrap_or(("", prefix));
    let marker_pattern = regex::Regex::new(r"\[[0-9][0-9\s,;]*\]").expect("valid citation regex");
    // A citation wrapped by one soft newline can still refer to the preceding
    // line. Do not bind across a blank line, heading, or a fenced code line.
    let previous_line = previous.rsplit('\n').next().unwrap_or(previous).trim();
    let line_without_markers = marker_pattern.replace_all(line, " ");
    let paragraph = if line_without_markers.trim().is_empty()
        && !previous_line.starts_with(['#', '`', '~', '|'])
    {
        previous_line
    } else {
        line
    };
    let claim_start = marker_pattern
        .find_iter(paragraph)
        .last()
        .map_or(0, |marker| marker.end());
    clean_claim_fragment(&paragraph[claim_start..]).or_else(|| {
        let without_markers = marker_pattern.replace_all(paragraph, " ");
        clean_claim_fragment(&without_markers)
    })
}

fn clean_claim_fragment(value: &str) -> Option<String> {
    // Display anchors are separately resolved UI references, not assertions
    // made by the prose. Reuse their parser so the two grammars cannot drift.
    let mut prose = value.to_owned();
    for anchor in parse_answer_anchors(value).into_iter().rev() {
        prose.replace_range(anchor.start..anchor.end, " ");
    }
    let cleaned = prose
        .trim_start_matches(|ch: char| ch.is_whitespace() || matches!(ch, '-' | '*' | '#' | '>'))
        .replace(['*', '`', '#'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    cleaned
        .chars()
        .any(char::is_alphanumeric)
        .then(|| truncate_tail(&cleaned, 500))
}

fn citation_numbers(value: &str) -> Vec<usize> {
    let pattern = regex::Regex::new(r"\[([0-9][0-9\s,;]*)\]").expect("valid citation regex");
    pattern
        .captures_iter(value)
        .flat_map(|capture| {
            capture[1]
                .split(|ch: char| !ch.is_ascii_digit())
                .filter_map(|part| part.parse::<usize>().ok())
                .collect::<Vec<_>>()
        })
        .collect()
}

fn truncate_chars(value: &str, limit: usize) -> String {
    if value.chars().count() <= limit {
        return value.to_string();
    }
    value.chars().take(limit).collect()
}

fn truncate_tail(value: &str, limit: usize) -> String {
    let count = value.chars().count();
    if count <= limit {
        return value.to_string();
    }
    value.chars().skip(count - limit).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn evidence(id: &str, text: &str) -> EvidenceRecord {
        let mut record = EvidenceRecord::captured(
            "web",
            id,
            format!("https://example.com/{id}"),
            text,
            None,
            json!({}),
        )
        .expect("evidence");
        record.id = id.to_string();
        record
    }

    #[test]
    fn registry_numbers_are_stable_across_calls() {
        let mut registry = EvidenceRegistry::default();
        let first = evidence("a", "Alpha evidence is available.");
        let second = evidence("b", "Beta evidence is available.");

        assert_eq!(registry.register(std::slice::from_ref(&first)), vec![1]);
        assert_eq!(registry.register(&[second, first]), vec![2, 1]);
        assert_eq!(registry.evidence_count(), 2);
    }

    #[test]
    fn registry_resolves_only_valid_one_based_numbers() {
        let mut registry = EvidenceRegistry::default();
        registry.register(&[evidence("a", "Alpha evidence is available.")]);

        assert_eq!(registry.record_for_number(1).unwrap().id, "a");
        assert!(registry.record_for_number(0).is_none());
        assert!(registry.record_for_number(2).is_none());
    }

    #[test]
    fn capture_identity_reuses_unchanged_content_but_versions_changed_content() {
        let first = EvidenceRecord::captured(
            "web",
            "Live page",
            "https://example.com/live",
            "The price is 5 to 1.",
            None,
            json!({}),
        )
        .expect("first capture");
        let unchanged = EvidenceRecord::captured(
            "web",
            "Live page",
            "https://example.com/live",
            "The price is 5 to 1.",
            None,
            json!({}),
        )
        .expect("unchanged capture");
        let changed = EvidenceRecord::captured(
            "web",
            "Live page",
            "https://example.com/live",
            "The price is now 6 to 1.",
            None,
            json!({}),
        )
        .expect("changed capture");

        assert_eq!(first.source_id, changed.source_id);
        assert_eq!(first.id, unchanged.id);
        assert_ne!(first.id, changed.id);

        let mut registry = EvidenceRegistry::default();
        assert_eq!(
            registry.register(&[first, unchanged, changed]),
            vec![1, 1, 2]
        );
    }

    #[test]
    fn cited_records_select_the_claim_supporting_passage() {
        let mut registry = EvidenceRegistry::default();
        registry.register(&[evidence(
            "source",
            "The introduction is generic. England are priced at 5 to 1 to win the tournament.",
        )]);

        let records = registry.cited_records("England's current price is 5 to 1 [1].");

        assert_eq!(records.len(), 1);
        assert!(records[0].evidence.excerpt.contains("5 to 1"));
        assert!(records[0].evidence.source_offset_start.unwrap_or_default() > 0);
        assert_eq!(
            records[0].evidence.source_offset_end.unwrap_or_default()
                - records[0].evidence.source_offset_start.unwrap_or_default(),
            records[0].evidence.excerpt.chars().count() as i64
        );
        assert_eq!(
            records[0].evidence.metadata["claimText"],
            "England's current price is 5 to 1"
        );
    }

    #[test]
    fn anchor_prefers_adjacent_prose_over_keyword_heavy_tracking_metadata() {
        let passage = "World Cup semifinals bracket - Yahoo Sports\n\
Forty-eight teams began the 2026 FIFA World Cup. Now only four remain: France, Spain, England and defending champion Argentina.\n\
The semifinal bracket is set after the quarterfinal round.\n\
Structured page data\n\
contentMeta.adMeta.site_attribute: wiki_topics=\"Switzerland;Argentina;England;Spain;France;2026_FIFA_World_Cup\" ctopid=\"2074500\" hashtag=\"2026worldcup\"";
        let claim = "The four remaining semi-finalists at the 2026 FIFA World Cup are France, Spain, England, and Argentina";

        let anchor = resolve_evidence_anchor(passage, claim);

        assert!(anchor.excerpt.contains("Forty-eight teams began"));
        assert!(anchor.excerpt.contains("Now only four remain"));
        assert!(!anchor.excerpt.contains("site_attribute"));
        let anchored = passage
            .chars()
            .skip(anchor.source_offset_start as usize)
            .take((anchor.source_offset_end - anchor.source_offset_start) as usize)
            .collect::<String>();
        assert_eq!(anchored, anchor.excerpt);
    }

    #[test]
    fn repeated_source_number_splits_only_for_distinct_claim_anchors() {
        let mut registry = EvidenceRegistry::default();
        registry.register(&[evidence(
            "england",
            "England entered every World Cup from 1950 and failed to qualify three times. England topped Group L in 2026 before beating DR Congo in the round of 32.",
        )]);

        let resolved = registry.resolve_cited_answer(
            "England failed to qualify three times [1]. The 2026 run included a round-of-32 win over DR Congo [1]. England failed to qualify three times [1].",
        );

        assert_eq!(
            resolved.answer,
            "England failed to qualify three times [1]. The 2026 run included a round-of-32 win over DR Congo [2]. England failed to qualify three times [1]."
        );
        assert_eq!(resolved.citations.len(), 2);
        assert_ne!(
            resolved.citations[0].evidence.id,
            resolved.citations[1].evidence.id
        );
        assert!(resolved.citations[0]
            .evidence
            .excerpt
            .contains("failed to qualify"));
        assert!(resolved.citations[1].evidence.excerpt.contains("DR Congo"));
    }

    #[test]
    fn cited_cell_values_survive_introductory_wording_but_require_exact_coordinates_and_values() {
        let mut registry = EvidenceRegistry::default();
        registry.register(&[evidence(
            "a",
            concat!(
                "Live spreadsheet model query returned 4 rows.\n",
                "Row 3 | ownership-a!A2 | display_value: Workbook A\n",
                "Row 4 | ownership-a!B2 | cell_ref: B2 | display_value: 43 | value_type: n"
            ),
        )]);
        for claim in [
            "Workbook A B2 is 43 [1].",
            "Current live cells: Workbook A B2 is 43 [1].",
            "Current live cells: Workbook A B2 is 43 [1]. Another paragraph.",
        ] {
            let resolved = registry.resolve_cited_answer(claim);
            assert_eq!(resolved.citations.len(), 1, "{claim}");
            assert_eq!(resolved.unresolved_citations, 0, "{claim}");
        }
        for claim in [
            "Workbook A B2 is 99 [1].",
            "Current live cells: Workbook A C2 is 43 [1].",
            "Workbook A B2 is 43 and increased by 20 [1].",
            "Workbook A B2 proves excellent financial performance [1].",
        ] {
            let resolved = registry.resolve_cited_answer(claim);
            assert!(resolved.citations.is_empty(), "{claim}");
            assert_eq!(resolved.unresolved_citations, 1, "{claim}");
        }
    }

    #[test]
    fn typed_cell_predicates_reject_contradictions_and_keep_comparison_anchors() {
        use super::super::numeric_cell_claim::CapturedCell;
        let quote = "Row 1 | Revenue!B2 | cell_ref: B2 | display_value: 43 | value_type: n";
        let passage = format!(
            "{quote}\nRow 2 | Revenue!C2 | cell_ref: C2 | display_value: 40 | value_type: n"
        );
        let mut record = evidence("numeric", &passage);
        record.source_type = "spreadsheet".into();
        record.metadata["numericCellEvidence"] = json!([CapturedCell {
            sheet: "Revenue".into(),
            cell: "B2".into(),
            value: "43".into(),
            value_type: "n".into(),
            quote: quote.into(),
            start: 0,
            end: quote.chars().count() as i64,
        }]);
        assert!(render_registered_evidence(&[record.clone()], &[1])
            .contains(super::super::numeric_cell_claim::GUIDANCE));
        let mut registry = EvidenceRegistry::default();
        registry.register(&[record.clone()]);
        for claim in [
            "Workbook A B2 is not 43 [1].",
            "B2 is 99 [1].",
            "B2 is 43% [1].",
            "B2 is 43 and profits are guaranteed [1].",
        ] {
            let resolved = registry.resolve_cited_answer(claim);
            assert!(resolved.citations.is_empty(), "{claim}");
            assert_eq!(resolved.unresolved_citations, 1, "{claim}");
        }
        for claim in [
            "Workbook A B2 is 43 [1].",
            "B2 is greater than 40 [1].",
            "B2 is not 99 [1].",
            "B2 <= 43 [1].",
            "B2 > 40 [1].",
            "> Workbook A B2 is 43 [1].",
        ] {
            let resolved = registry.resolve_cited_answer(claim);
            assert_eq!(resolved.citations.len(), 1, "{claim}");
            assert_eq!(resolved.citations[0].evidence.excerpt, quote);
            assert_eq!(resolved.citations[0].evidence.metadata["cellRef"], "B2");
            assert_eq!(resolved.unresolved_citations, 0, "{claim}");
        }
        let comparison =
            super::super::spreadsheet_model_tools::resolve_spreadsheet_evidence_for_claim(
                record.clone(),
                "B2 is greater than 40",
            );
        assert_eq!(comparison.excerpt, quote);
        assert_eq!(comparison.metadata["cellRef"], "B2");
        record.metadata["numericCellEvidence"][0]["quote"] = json!("different captured bytes");
        let mut registry = EvidenceRegistry::default();
        registry.register(&[record]);
        assert!(registry
            .resolve_cited_answer("B2 is 43 [1].")
            .citations
            .is_empty());
    }

    #[test]
    fn unsupported_claim_drops_the_marker_instead_of_forcing_an_anchor() {
        let mut registry = EvidenceRegistry::default();
        registry.register(&[evidence(
            "glasswork",
            "GlassWork is open source. Fedora / RHEL GlassWork-x64.rpm - latest.",
        )]);

        let resolved = registry
            .resolve_cited_answer("GlassWork's integrations are more limited at this stage [1].");

        assert_eq!(
            resolved.answer,
            "GlassWork's integrations are more limited at this stage."
        );
        assert!(resolved.citations.is_empty());
        assert_eq!(resolved.unresolved_citations, 1);
    }

    #[test]
    fn cites_matching_row_even_when_a_conflicting_row_has_more_overlap() {
        let correct = "Fiscal 2026 companywide operating revenue: $42 million.";
        let wrong = "The European segment's reported annual operating revenue reached a total of $43 million for fiscal 2026.";
        let answer = "Companywide reported annual operating revenue reached a total of $42 million for fiscal 2026 [1].";
        for source in [
            correct.to_string(),
            format!("{wrong}\n{correct}"),
            format!("{correct}\n\n{wrong}"),
            format!("{}\n{correct}", wrong.trim_end_matches('.')),
        ] {
            let mut registry = EvidenceRegistry::default();
            registry.register(&[evidence("financials", &source)]);
            let resolved = registry.resolve_cited_answer(answer);
            assert_eq!(resolved.unresolved_citations, 0, "{source}");
            let citation = &resolved.citations[0].evidence;
            assert_eq!(citation.excerpt, correct);
            let start = citation.source_offset_start.unwrap() as usize;
            let end = citation.source_offset_end.unwrap() as usize;
            assert_eq!(
                source
                    .chars()
                    .skip(start)
                    .take(end - start)
                    .collect::<String>(),
                correct
            );
        }
        let mut registry = EvidenceRegistry::default();
        registry.register(&[evidence("wrong", wrong)]);
        assert_eq!(
            registry.resolve_cited_answer(answer).unresolved_citations,
            1
        );
    }

    #[test]
    fn financial_amounts_require_matching_scale_sign_metric_period_and_basis() {
        let claim = "Fiscal 2026 companywide operating revenue was $33242 million [1].";
        for (source, supported) in [
            ("Fiscal 2026 companywide operating revenue was $33,242 million.", true),
            ("Fiscal 2026 companywide operating revenue was $33.242 billion.", true),
            ("Fiscal 2026 companywide operating revenue was $33.242 million.", false),
            ("Fiscal 2026 companywide operating revenue was ($33,242 million).", false),
            ("Fiscal 2026 companywide operating expenses were $33,242 million.", false),
            ("Fiscal 2025 companywide operating revenue was $33,242 million. Fiscal 2026 companywide operating revenue was $45,000 million.", false),
            ("Fiscal 2026 pro forma companywide operating revenue was $33,242 million.", false),
            ("Fiscal 2026 companywide operating revenue was $33,242 million for the six months.", false),
        ] {
            for source_type in ["web", "gr"] {
                let mut registry = EvidenceRegistry::default();
                let mut record = evidence("financials", source);
                record.source_type = source_type.to_string();
                registry.register(&[record]);
                let resolved = registry.resolve_cited_answer(claim);
                assert_eq!(resolved.citations.len(), usize::from(supported), "{source_type}: {source}");
                assert_eq!(resolved.unresolved_citations, usize::from(!supported), "{source_type}: {source}");
            }
        }
    }

    fn supported(claim: &str, source: &str) -> bool {
        let mut registry = EvidenceRegistry::default();
        registry.register(&[evidence("financials", source)]);
        registry.resolve_cited_answer(claim).citations.len() == 1
    }

    #[test]
    fn abbreviated_dollar_scales_are_compared_as_amounts() {
        for (claim, source, expected) in [
            (
                "Net income was $412M [1].",
                "Net income was $999 million.",
                false,
            ),
            (
                "Net income was $412M [1].",
                "Net income was $412 billion.",
                false,
            ),
            (
                "Net income was $412M [1].",
                "Net income was $412 million.",
                true,
            ),
            ("Net income was $5.2B [1].", "Net income was $5.9B.", false),
            ("Net income was $5.2B [1].", "Net income was $5.2M.", false),
            (
                "Net income was $5.2bn [1].",
                "Net income was $5,200 million.",
                true,
            ),
            (
                "Net income was $750K [1].",
                "Net income was $0.75 million.",
                true,
            ),
        ] {
            assert_eq!(supported(claim, source), expected, "{claim} / {source}");
        }
    }

    #[test]
    fn numbers_match_whole_with_their_decimals_and_sign() {
        for (claim, source, expected) in [
            (
                "Revenue grew 12.3% [1].",
                "Revenue grew 12.5% and margins rose 3.1 points.",
                false,
            ),
            (
                "Revenue grew 12.3% [1].",
                "Revenue grew 12.3% in the year.",
                true,
            ),
            (
                "Revenue grew 12.30% [1].",
                "Revenue grew 12.3% in the year.",
                true,
            ),
            (
                "Margin change was 5.2 points [1].",
                "Margin change was (5.2) points.",
                false,
            ),
            (
                "Margin change was -5.2 points [1].",
                "Margin change was (5.2) points.",
                true,
            ),
            (
                "Stores numbered 1,204 [1].",
                "Stores numbered 1204 at year end.",
                true,
            ),
            (
                "Stores numbered 204 [1].",
                "Stores numbered 1,204 at year end.",
                false,
            ),
            (
                "Revenue grew over 2025-2026 [1].",
                "Revenue grew over 2025 and 2026.",
                true,
            ),
        ] {
            assert_eq!(supported(claim, source), expected, "{claim} / {source}");
        }
    }

    #[test]
    fn a_metric_qualifier_only_the_evidence_holds_is_a_different_metric() {
        for (claim, source, expected) in [
            (
                "Fiscal 2026 revenue was $33,242 million [1].",
                "Fiscal 2026 cost of revenue was $33,242 million.",
                false,
            ),
            (
                "Fiscal 2026 revenue was $33,242 million [1].",
                "Fiscal 2026 deferred revenue was $33,242 million.",
                false,
            ),
            (
                "Fiscal 2026 income was $5 million [1].",
                "Fiscal 2026 net income was $5 million.",
                false,
            ),
            (
                "Fiscal 2026 net income was $5 million [1].",
                "Fiscal 2026 income was $5 million.",
                false,
            ),
            (
                "Fiscal 2026 cost of revenue was $33,242 million [1].",
                "Fiscal 2026 cost of revenue was $33,242 million.",
                true,
            ),
        ] {
            assert_eq!(supported(claim, source), expected, "{claim} / {source}");
        }
    }

    #[test]
    fn wrapped_markers_bind_to_prose_but_unbound_markers_are_not_claim_citations() {
        let mut registry = EvidenceRegistry::default();
        registry.register(&[evidence(
            "financials",
            "Fiscal 2026 companywide operating revenue was $42 million.",
        )]);
        for separator in [" ", "\n", ".\n  "] {
            let answer =
                format!("Fiscal 2026 companywide operating revenue was $42 million{separator}[1]");
            let resolved = registry.resolve_cited_answer(&answer);
            assert_eq!(resolved.citations.len(), 1, "{answer}");
            assert!(resolved.citations[0].evidence.metadata["claimText"].is_string());
        }
        for answer in [
            "Fiscal 2026 companywide operating revenue was $43 million [1].",
            "Fiscal 2026 companywide operating revenue was $43 million\n[1].",
            "Fiscal 2026 companywide operating revenue was $43 million.\n[1]",
            "Fiscal 2026 companywide operating revenue was $42 million\n\n[1]",
            "### Sources\n[1]",
            "[1]",
        ] {
            let resolved = registry.resolve_cited_answer(answer);
            assert!(resolved.citations.is_empty(), "{answer}");
            assert_eq!(resolved.unresolved_citations, 1, "{answer}");
        }
    }

    #[test]
    fn displayed_bounded_quote_itself_supports_the_claim() {
        let claim = "Fiscal 2026 companywide operating revenue was $42 million";
        let padding = "écliptic narrative ".repeat(48);
        let answer = format!("{claim} [1].");
        for (source, supported) in [
            (format!("{claim} {padding}."), true),
            (format!("{padding}{claim}."), true),
            (
                format!("Fiscal 2026 companywide operating revenue was {padding}$42 million."),
                false,
            ),
            (
                format!("{padding}Fiscal 2026 companywide operating revenue was $43 million."),
                false,
            ),
        ] {
            let mut registry = EvidenceRegistry::default();
            registry.register(&[evidence("financials", &source)]);
            let resolved = registry.resolve_cited_answer(&answer);
            assert_eq!(resolved.citations.len(), usize::from(supported), "{source}");
            if let Some(citation) = resolved.citations.first() {
                let citation = &citation.evidence;
                assert!(citation.excerpt.chars().count() <= MAX_EXCERPT_CHARS);
                assert!(citation
                    .excerpt
                    .contains("Fiscal 2026 companywide operating revenue"));
                assert!(citation.excerpt.contains("$42 million"));
                let start = citation.source_offset_start.unwrap() as usize;
                let end = citation.source_offset_end.unwrap() as usize;
                assert_eq!(
                    source
                        .chars()
                        .skip(start)
                        .take(end - start)
                        .collect::<String>(),
                    citation.excerpt
                );
            }
        }
    }

    #[test]
    fn evidence_runs_drop_unbacked_detached_markers_but_preserve_array_indices() {
        let mut registry = EvidenceRegistry::default();
        registry.register(&[evidence(
            "source",
            "The workbook total is 1,270 bananas for the week.",
        )]);

        let resolved = registry.resolve_cited_answer(
            "The workbook total is 1,270 bananas [1]. Unknown claim [9]. Use items[2].",
        );

        assert_eq!(
            resolved.answer,
            "The workbook total is 1,270 bananas [1]. Unknown claim. Use items[2]."
        );
        assert_eq!(resolved.citations.len(), 1);
    }

    #[test]
    fn brackets_in_markdown_code_are_never_citation_markers() {
        let mut registry = EvidenceRegistry::default();
        registry.register(&[
            evidence("a", "Alpha evidence is available."),
            evidence("b", "Beta evidence is available."),
            evidence("c", "Gamma evidence is available."),
            evidence("d", "Delta evidence is available."),
            evidence("e", "Epsilon evidence is available."),
        ]);
        let answer = "Set the ports:\n\n```rust\nlet ports = [8080, 3000];\nlet pair = [1, 2];\n```\n\nThen keep `retries = [0]` as is. Unknown claim [11].";

        let resolved = registry.resolve_cited_answer(answer);

        assert_eq!(
            resolved.answer,
            "Set the ports:\n\n```rust\nlet ports = [8080, 3000];\nlet pair = [1, 2];\n```\n\nThen keep `retries = [0]` as is. Unknown claim."
        );
        assert!(resolved.citations.is_empty());
        assert_eq!(
            strip_resolved_citation_markers("Use `pair = [1]` here [1].", 1),
            "Use `pair = [1]` here."
        );
    }

    #[test]
    fn numeric_link_labels_and_multi_backtick_code_are_not_citations() {
        let mut registry = EvidenceRegistry::default();
        registry.register(&[evidence("source", "Alpha evidence is available.")]);
        let notation = "Read Appendix [1](https://example.com). Keep ``literal ` [1]`` and `[1]` and items[1].";
        let answer = format!("{notation} Not backed [1].");
        let resolved = registry.resolve_cited_answer(&answer);
        assert!(resolved.citations.is_empty());
        assert_eq!(resolved.unresolved_citations, 1);
        assert_eq!(resolved.answer, format!("{notation} Not backed."));
        assert_eq!(strip_resolved_citation_markers(&answer, 1), resolved.answer);
    }

    #[test]
    fn persistence_fallback_strips_only_resolved_display_markers() {
        assert_eq!(
            strip_resolved_citation_markers(
                "| Total | 1,270 [2] |\nUse items[2]. Keep unrelated [9].",
                2,
            ),
            "| Total | 1,270 |\nUse items[2]. Keep unrelated [9]."
        );
    }

    #[test]
    fn generic_semantic_overlap_does_not_support_a_specific_quality_claim() {
        let mut registry = EvidenceRegistry::default();
        registry.register(&[evidence(
            "learned-hasher",
            "The goal is to learn a mapping from embedding space to a binary code space that preserves semantic similarity relationships.",
        )]);

        let resolved = registry.resolve_cited_answer(
            "Lower semantic fidelity captures surface similarity rather than deep semantic meaning [1].",
        );

        assert_eq!(
            resolved.answer,
            "Lower semantic fidelity captures surface similarity rather than deep semantic meaning."
        );
        assert!(resolved.citations.is_empty());
    }

    #[test]
    fn supported_claim_keeps_the_exact_matching_sentence() {
        let passage = "Connect your tools. With more than 1,400 plugins available, ChatGPT can pull context from the tools and workflows you already use.";
        let anchor =
            resolve_supported_evidence_anchor(passage, "ChatGPT Work supports 1,400+ plugins")
                .expect("supported anchor");

        assert!(anchor.excerpt.contains("1,400 plugins"));
        assert!(!anchor.excerpt.contains("Connect your tools"));
    }

    #[test]
    fn sparse_model_source_numbers_become_dense_display_numbers() {
        let mut registry = EvidenceRegistry::default();
        registry.register(&[
            evidence("one", "England entered the tournament seventeen times."),
            evidence("two", "England won the title in 1966."),
            evidence("three", "England reached four semi-finals."),
            evidence("four", "This gathered source was not cited."),
            evidence("five", "England reached the 2026 semi-final."),
        ]);

        let resolved = registry.resolve_cited_answer(
            "England entered seventeen tournaments [1]. It won in 1966 [2]. It reached four semi-finals [3], including 2026 [5].",
        );

        assert_eq!(
            resolved.answer,
            "England entered seventeen tournaments [1]. It won in 1966 [2]. It reached four semi-finals [3], including 2026 [4]."
        );
        assert_eq!(
            resolved
                .citations
                .iter()
                .map(|citation| citation.number)
                .collect::<Vec<_>>(),
            vec![1, 2, 3, 4]
        );
    }

    #[test]
    fn sports_score_digits_do_not_outweigh_the_named_teams_and_year() {
        let passage = "It was the venue for Brazil's 4-1 win in 1970 and Argentina's 3-2 win in 1986.\nThe semi-finals for the 2026 World Cup are set, as England prepare to meet Argentina in a blockbuster clash in Atlanta.";
        let claim = "2026 Canada/Mexico/USA Semi-finals ongoing Beat Norway 2-1; face Argentina in semi-final in Atlanta";

        let anchor = resolve_evidence_anchor(passage, claim);

        assert!(anchor.excerpt.contains("2026 World Cup"));
        assert!(anchor.excerpt.contains("Argentina"));
        assert!(!anchor.excerpt.contains("Brazil's 4-1"));
    }

    #[test]
    fn adjacent_marker_groups_share_the_same_preceding_claim() {
        let answer = "England won its sole World Cup title in 1966 [1][2].";
        let starts = regex::Regex::new(r"\[[0-9]+\]")
            .unwrap()
            .find_iter(answer)
            .map(|matched| matched.start())
            .collect::<Vec<_>>();

        assert_eq!(
            claim_before_marker(answer, starts[0]),
            claim_before_marker(answer, starts[1])
        );
        assert_eq!(
            claim_before_marker(answer, starts[1]).as_deref(),
            Some("England won its sole World Cup title in 1966")
        );
    }

    #[test]
    fn parse_answer_anchors_extracts_each_kind_and_reference() {
        let parsed = parse_answer_anchors(
            "[[cell:B4]] [[range:Sheet 1!B4:D8]] [[val:Sheet1!D8]] \
             [[name:Rev_1Q27]] [[assumption:Base case]] [[batch:12]]",
        );

        assert_eq!(
            parsed
                .iter()
                .map(|anchor| (anchor.kind.as_str(), anchor.reference.as_str()))
                .collect::<Vec<_>>(),
            vec![
                ("cell", "B4"),
                ("range", "Sheet 1!B4:D8"),
                ("val", "Sheet1!D8"),
                ("name", "Rev_1Q27"),
                ("assumption", "Base case"),
                ("batch", "12"),
            ]
        );
        assert!(parsed.windows(2).all(|pair| pair[0].end <= pair[1].start));
    }

    #[test]
    fn workbook_answer_anchors_match_the_shared_fixture() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../fixtures/spreadsheet/workbook_answer_anchors.json"
        ))
        .unwrap();
        for case in fixture["cases"].as_array().unwrap() {
            let answer = case["answer"].as_str().unwrap();
            let parsed = parse_answer_anchors(answer);
            let anchors = parsed
                .iter()
                .map(|anchor| {
                    let (workbook, inner) = split_anchor_workbook(&anchor.reference);
                    serde_json::json!({
                        "kind": anchor.kind,
                        "reference": anchor.reference,
                        "workbook": workbook,
                        "inner": inner,
                    })
                })
                .collect::<Vec<_>>();
            assert_eq!(serde_json::json!(anchors), case["anchors"], "{answer}");
        }
    }

    #[test]
    fn anchor_markers_do_not_disturb_numeric_citations() {
        let mut registry = EvidenceRegistry::default();
        registry.register(&[evidence("revenue", "Revenue grew in the reported period.")]);

        let resolved =
            registry.resolve_cited_answer("Revenue [[val:B4]] grew in the reported period [1].");

        assert_eq!(
            resolved.answer,
            "Revenue [[val:B4]] grew in the reported period [1]."
        );
        assert_eq!(resolved.citations.len(), 1);
    }
}
