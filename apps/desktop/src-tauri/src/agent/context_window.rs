//! Context-window accounting + compaction-decision logic (Commit 8 of
//! the SDK-ideas push).
//!
//! The agent's `history: Vec<Message>` accumulates with every turn.
//! On long-running runs (multi-step Workroom refactors, Grounded Research source
//! sweeps, Workroom sessions resumed across a day) the history can
//! eventually exceed the model's context window, after which the
//! provider truncates silently or rejects the request entirely.
//!
//! This module decides *when* to compact. The actual summarization
//! lives in `agent::compactor`. We split them so:
//!
//! 1. The token-estimation + threshold logic is a pure function and
//!    cheap to unit-test against fixed strings.
//! 2. The compactor only runs when this module says so, keeping the
//!    decision auditable.
//!
//! Tokenization: we use a rough 4-chars-per-token approximation. This
//! is the standard rule-of-thumb and biases conservative (English
//! prose averages ~4.5 chars/token; 4 means we estimate slightly
//! high, which means we trigger compaction slightly earlier — the
//! safe direction).

use crate::llm::{Message, MessageRole};

/// Tier-1 ("light") compaction: clear stale tool results in place before
/// any summarisation runs. Old file reads and search output are spent
/// fuel; each cleared result keeps a restorable stub (its first line —
/// usually the path/locator — plus an explicit marker) so the agent can
/// re-run the tool if it turns out to matter. The head message and the
/// most recent `PROTECT_RECENT_MESSAGES` are never touched.
pub const PROTECT_RECENT_MESSAGES: usize = 10;
const PROTECT_RECENT_TOOL_TURNS: usize = 4;
/// Stub kept from a cleared tool result, in chars.
pub const TOOL_RESULT_STUB_CHARS: usize = 160;
const CLEARED_MARKER: &str = "[tool result cleared to save context";
/// Amortize prefix rewrites across a useful batch; small windows scale this
/// down to one eighth of their compaction trigger.
const SQUASH_MIN_TOKENS: usize = 8_000;
/// A large context window must not imply an equally large working set of
/// tool evidence. This is a pruning trigger, not a provider TPM guarantee:
/// recent messages remain intact, and prefix rewrites still require a batch.
const MAX_TOOL_EVIDENCE_TOKENS: usize = 64_000;

fn stale_tool_result_range(messages: &[Message], evidence_budget: usize) -> std::ops::Range<usize> {
    let head = messages.len().min(1);
    let mut end = messages
        .len()
        .saturating_sub(PROTECT_RECENT_MESSAGES)
        .max(head);
    let mut turns = messages[end..]
        .iter()
        .filter(|m| matches!(m.role, MessageRole::Assistant))
        .count();
    // Ten result messages are not ten model turns. Extend protection across
    // whole recent batches, but spend at most half the SAME evidence budget
    // on this extension. Oversized batches retain the existing ten-message
    // floor; full compaction/request-size recovery can still shrink them.
    while end > head && turns < PROTECT_RECENT_TOOL_TURNS {
        let boundary = messages[..end]
            .iter()
            .rposition(|message| !matches!(message.role, MessageRole::Tool))
            .unwrap_or(head)
            .max(head);
        if estimate_tool_evidence_tokens(&messages[boundary..]) > evidence_budget / 2 {
            break;
        }
        end = boundary;
        if matches!(messages[end].role, MessageRole::Assistant) {
            turns += 1;
        }
        if matches!(messages[end].role, MessageRole::User) {
            break;
        }
        if end == head {
            break;
        }
    }
    head..end
}

pub(super) fn is_cleared_tool_result(message: &Message) -> bool {
    matches!(message.role, MessageRole::Tool) && message.content.contains(CLEARED_MARKER)
}

fn is_clearable_tool_result(message: &Message) -> bool {
    matches!(message.role, MessageRole::Tool)
        && !is_cleared_tool_result(message)
        && message
            .content
            .chars()
            .nth(TOOL_RESULT_STUB_CHARS)
            .is_some()
}

pub fn clear_stale_tool_results(messages: &mut [Message]) -> usize {
    clear_stale_tool_results_with_budget(messages, MAX_TOOL_EVIDENCE_TOKENS)
}

pub fn clear_stale_tool_results_with_budget(
    messages: &mut [Message],
    evidence_budget: usize,
) -> usize {
    let stale = stale_tool_result_range(messages, evidence_budget);
    let mut cleared = 0;
    for message in &mut messages[stale] {
        if stub_tool_result(message) {
            cleared += 1;
        }
    }
    cleared
}

/// Replace one tool result with its restorable stub (first line plus the
/// cleared marker). Returns false when the message is not a clearable tool
/// result — wrong role, already stubbed, or already cheap.
fn stub_tool_result(message: &mut Message) -> bool {
    if !is_clearable_tool_result(message) {
        return false;
    }
    let total_chars = message.content.chars().count();
    let reference = super::result_projection::retention_reference(&message.content);
    let stub: String = message
        .content
        .lines()
        .next()
        .unwrap_or("")
        .chars()
        .take(TOOL_RESULT_STUB_CHARS)
        .collect();
    let replacement = format!(
        "{stub}\n{reference}\n{CLEARED_MARKER} — original {total_chars} chars; \
         retrieve resultHandle/handleId with result_slice when present, otherwise \
         issue a narrower read using the original tool arguments; do not replay mutations]"
    );
    if replacement.len() >= message.content.len() {
        return false;
    }
    message.content = replacement;
    // Stale images are spent context too; retain the retrieval reference.
    message.images = None;
    true
}

/// Emergency shrink after a provider rejected the REQUEST size (a payload
/// over the per-minute token ceiling, not the context window): stub the
/// LARGEST tool results — newest included, only the head untouched — until
/// the estimate fits `target_tokens`. Recency is the wrong axis here: the
/// offending payloads are typically the newest messages, exactly the ones
/// `clear_stale_tool_results` deliberately protects. Returns how many
/// results were stubbed; stops early when nothing clearable remains.
pub fn shrink_history_to_estimate(messages: &mut [Message], target_tokens: usize) -> usize {
    let mut cleared = 0;
    let mut candidates: Vec<usize> = messages
        .iter()
        .enumerate()
        .skip(1)
        .filter(|(_, message)| is_clearable_tool_result(message))
        .map(|(index, _)| index)
        .collect();
    candidates.sort_unstable_by_key(|&index| std::cmp::Reverse(messages[index].content.len()));
    for index in candidates {
        if estimate_tokens(messages) <= target_tokens {
            break;
        }
        if stub_tool_result(&mut messages[index]) {
            cleared += 1;
        }
        // A result consisting mostly of protected semantic fields can be
        // cheaper intact. Skip it; other results may still shrink usefully.
    }
    cleared
}

/// Returns `None` for unknown models — we then fall back to
/// `DEFAULT_CONTEXT_WINDOW_TOKENS` and trigger conservatively. GlassRouter's
/// generated catalog owns provider-specific limits.
pub fn context_window_tokens(provider_type: &str, model: &str) -> Option<u32> {
    crate::model_catalog::model_facts(crate::chatgpt::catalog_provider(provider_type), model)
        .map(|facts| facts.context_window_tokens)
}

/// When the model isn't in the registry, assume a 128k window. This
/// matches GPT-4o-class models and is conservative for newer / larger
/// frontier models. The cost of being slightly conservative is
/// triggering compaction earlier than strictly necessary; the cost of
/// being too generous is the provider rejecting the request mid-run.
pub const DEFAULT_CONTEXT_WINDOW_TOKENS: u32 = 128_000;

/// Headroom kept free above the working history: the next turn's tool
/// manifest and system prompt (~10k tokens on Workroom), the response
/// itself, and slack for this module's estimate being an approximation.
///
/// Compaction fires at `window - reserve` rather than at a fixed
/// fraction. A fraction wastes window on large models (75% of 200k
/// compacts 50k early) and compacting early is not free: every
/// compaction invalidates the prompt cache, spends a summariser call,
/// and loses fidelity. The reserve is clamped to half the window so
/// small local models still compact instead of triggering on message one.
const MIN_COMPACTION_RESERVE_TOKENS: u32 = 24_000;

pub fn compaction_reserve_tokens(window: u32) -> u32 {
    MIN_COMPACTION_RESERVE_TOKENS
        .max(window / 10)
        .min(window / 2)
}

/// The history size at which compaction fires for a given window.
pub fn compaction_trigger_tokens(window: u32) -> u32 {
    window.saturating_sub(compaction_reserve_tokens(window))
}

/// Crude per-message token estimate. Sums message content lengths and
/// divides by 4, plus a 4-token overhead per message for the role / tool
/// metadata the provider serializes around the content.
///
/// Tool-call arguments count too. They used to be skipped as "short
/// relative to assistant prose", which holds for a shell command and
/// fails badly for a `spreadsheet_edit` batch writing hundreds of cells
/// — there the arguments are the largest thing in the history, and
/// undercounting them means hitting the provider's wall without ever
/// triggering compaction.
/// Prose-scale estimate for a standalone block of text — a system prompt or a
/// serialized tool definition, neither of which is a `Message`.
///
/// Exists so the context meter's three components all come from THIS module.
/// They used to be computed as `chars / 4` at the emission site while the
/// `compaction_trigger_tokens` shipped in the same payload was derived from
/// `estimate_tokens`, so the bar compared an undercount against a threshold
/// measured on a different scale.
pub fn estimate_text_tokens(text_chars: usize) -> usize {
    text_chars / 4
}

/// Characters one tool definition adds to every request: its name,
/// description and compact schema. The Metrics meter and the Workbench size
/// lock both use it.
pub fn tool_definition_chars(definition: &crate::llm::ToolDefinition) -> usize {
    definition.name.chars().count()
        + definition.description.chars().count()
        + definition.parameters.to_string().chars().count()
}

pub fn estimate_tokens(messages: &[Message]) -> usize {
    let text_tokens: usize = messages
        .iter()
        .map(|m| {
            // Dense JSON/numeric tool output tokenizes WORSE than the
            // chars/4 prose rule — the FEVR run's provider counted
            // 500,713 tokens for a history the old estimator sized
            // ~30% smaller, so nothing defensive ever fired. Tool
            // results (and tool-call arguments, same JSON shape) are
            // estimated at chars/3; prose keeps chars/4.
            let content_tokens = if matches!(m.role, MessageRole::Tool) {
                m.content.len() / 3
            } else {
                m.content.len() / 4
            };
            let args_tokens = m.tool_calls.as_ref().map_or(0, |calls| {
                calls
                    .iter()
                    .map(|call| (call.function.name.len() + call.function.arguments.len()) / 3)
                    .sum::<usize>()
            });
            // Replayed provider reasoning state (encrypted reasoning items)
            // re-enters the request as input — size it like the JSON it is.
            let reasoning_tokens = m.reasoning_details.as_ref().map_or(0, |details| {
                details
                    .iter()
                    .map(|detail| detail.to_string().len() / 3)
                    .sum::<usize>()
            });
            content_tokens + args_tokens + reasoning_tokens
        })
        .sum();
    // Flat vision-token approximation: ~1600 tokens per attached image.
    let image_tokens: usize = messages
        .iter()
        .map(|m| m.images.as_ref().map_or(0, |images| images.len() * 1600))
        .sum();
    let per_message_overhead = messages.len() * 4;
    text_tokens + image_tokens + per_message_overhead
}

/// Conservative per-provider REQUEST budget (tokens per single request),
/// distinct from the context window: a 1M-window model behind a 400k
/// tokens-per-minute org limit rejects any single request bigger than the
/// minute budget — the FEVR failure. Only providers with a documented,
/// commonly-hit ceiling get a default; a config override
/// (`provider_request_budget_tokens`) wins in both directions, so
/// high-tier orgs can raise it and low-tier orgs can lower it. `None`
/// means the context window is the only bound.
pub fn provider_request_budget_tokens(provider_type: &str) -> Option<u32> {
    match provider_type {
        // OpenAI long-context TPM tiers commonly sit at 400k/min; 350k
        // leaves headroom for the estimator's error band.
        "openai" => Some(350_000),
        _ => None,
    }
}

/// True when the history has grown past the configured fraction of
/// the model's context window. Caller should fire the compactor.
pub fn should_compact(messages: &[Message], provider_type: &str, model: &str) -> bool {
    should_compact_with_window(messages, provider_type, model, None)
}

/// Above half the compaction trigger OR the tool-evidence budget, clear
/// stale tool results in batches.
/// Each rewrite invalidates the provider's cached history prefix, so leave
/// small batches intact until enough eligible context accumulates. The
/// normal compactor and oversized-request recovery remain ungated.
///
/// Default-budget entry point for `should_squash_stale_results_with_budget`;
/// kept as the stable call shape for run configuration without overrides.
pub fn should_squash_stale_results(
    messages: &[Message],
    provider_type: &str,
    model: &str,
    context_window_override: Option<u32>,
) -> bool {
    should_squash_stale_results_with_budget(
        messages,
        provider_type,
        model,
        context_window_override,
        None,
    )
}

pub fn estimate_tool_evidence_tokens(messages: &[Message]) -> usize {
    messages
        .iter()
        .filter(|m| matches!(m.role, MessageRole::Tool))
        .map(|m| estimate_tokens(std::slice::from_ref(m)))
        .sum()
}

pub fn tool_evidence_budget_tokens(window: u32, override_tokens: Option<u32>) -> usize {
    override_tokens
        .map_or(MAX_TOOL_EVIDENCE_TOKENS, |tokens| tokens as usize)
        .min(compaction_trigger_tokens(window) as usize / 2)
        .max(1)
}

pub fn should_squash_stale_results_with_budget(
    messages: &[Message],
    provider_type: &str,
    model: &str,
    context_window_override: Option<u32>,
    evidence_budget_override: Option<u32>,
) -> bool {
    let estimate = estimate_tokens(messages).min(u32::MAX as usize) as u32;
    let window = context_window_override
        .or_else(|| context_window_tokens(provider_type, model))
        .unwrap_or(DEFAULT_CONTEXT_WINDOW_TOKENS);
    let trigger = compaction_trigger_tokens(window) as usize;
    if (estimate as usize) < trigger / 2
        && estimate_tool_evidence_tokens(messages)
            < tool_evidence_budget_tokens(window, evidence_budget_override)
    {
        return false;
    }
    let clearable_tokens: usize = messages[stale_tool_result_range(
        messages,
        tool_evidence_budget_tokens(window, evidence_budget_override),
    )]
    .iter()
    .filter(|message| is_clearable_tool_result(message))
    .map(|message| estimate_tokens(std::slice::from_ref(message)))
    .sum();
    clearable_tokens >= SQUASH_MIN_TOKENS.min(trigger / 8).max(1)
}

pub fn should_compact_with_window(
    messages: &[Message],
    provider_type: &str,
    model: &str,
    context_window_override: Option<u32>,
) -> bool {
    let estimate = estimate_tokens(messages).min(u32::MAX as usize) as u32;
    let window = context_window_override
        .or_else(|| context_window_tokens(provider_type, model))
        .unwrap_or(DEFAULT_CONTEXT_WINDOW_TOKENS);
    estimate >= compaction_trigger_tokens(window)
}

/// How many messages from the head of the history a compaction keeps
/// verbatim: the primary system prompt, plus the user's request when it sits
/// right after it (the `[system, user]` shape every run starts from) and the
/// two fit `head_budget_tokens`. A request too big for the budget is
/// summarised with the middle, so an oversized paste cannot hold the history
/// at the trigger. Only index 1 counts: a host-authored message there (a
/// compaction summary, a reminder) is not the request, and scanning further
/// would pin an older turn of a resumed history.
fn preserve_head_len(messages: &[Message], head_budget_tokens: usize) -> usize {
    let keeps_request = messages
        .get(1)
        .is_some_and(|message| matches!(message.role, MessageRole::User) && !message.host_authored)
        && estimate_tokens(&messages[..2]) <= head_budget_tokens;
    if keeps_request {
        2
    } else {
        1
    }
}

/// The verbatim head's budget: half the compaction trigger, so the head
/// cannot claim the room the summary and the tail need.
pub fn preserve_head_tokens(window: u32) -> usize {
    (compaction_trigger_tokens(window) / 2) as usize
}

/// The recent turns are what the model is reasoning about right now, so
/// the tail is preserved verbatim — measured in TOKENS, not messages.
/// A message count is the wrong unit: four messages can be four one-word
/// acknowledgements or four full workbook queries plus a render image.
/// Sized from the window so a small local model still has a middle left
/// to summarise.
const MAX_PRESERVE_TAIL_TOKENS: usize = 20_000;
const MIN_PRESERVE_TAIL_TOKENS: usize = 2_000;

pub fn preserve_tail_tokens(window: u32) -> usize {
    ((window / 8) as usize).clamp(MIN_PRESERVE_TAIL_TOKENS, MAX_PRESERVE_TAIL_TOKENS)
}

/// True when a message cannot legally start the preserved tail.
///
/// A tool result whose `tool_use` was summarised away is an orphan, and
/// Anthropic rejects the whole request for it. The boundary therefore
/// moves forward — into the summary — until the tail opens on a message
/// that stands alone.
fn orphans_if_first(message: &Message) -> bool {
    matches!(message.role, MessageRole::Tool)
}

/// Split history into (preserved-head, to-compact, preserved-tail).
/// The head is [`preserve_head_len`] messages within `head_budget_tokens`.
/// The tail grows backwards from the newest message until it reaches
/// `tail_budget_tokens`, then advances past any leading tool result.
/// An empty middle means the caller skips compaction.
pub fn split_for_compaction(
    messages: &[Message],
    head_budget_tokens: usize,
    tail_budget_tokens: usize,
) -> (&[Message], &[Message], &[Message]) {
    let len = messages.len();
    let head = preserve_head_len(messages, head_budget_tokens);
    if len <= head + 1 {
        return (messages, &[], &[]);
    }

    // Walk back from the newest message until the tail fills its budget.
    // Always keep at least one message, and always leave at least one
    // message in the middle — otherwise there is nothing to summarise.
    let mut tail_start = len - 1;
    while tail_start > head + 1
        && estimate_tokens(&messages[tail_start - 1..]) <= tail_budget_tokens
    {
        tail_start -= 1;
    }

    while tail_start < len && orphans_if_first(&messages[tail_start]) {
        tail_start += 1;
    }
    if tail_start <= head {
        return (messages, &[], &[]);
    }

    (
        &messages[..head],
        &messages[head..tail_start],
        &messages[tail_start..],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::Message;

    #[test]
    fn captured_code_read_batch_shape_replay_compares_retention_at_the_same_budget() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../fixtures/compaction/code-trial-read-batches.json"
        ))
        .unwrap();
        let batches: Vec<Vec<usize>> = serde_json::from_value(fixture["batches"].clone()).unwrap();
        let repeats: Vec<[usize; 2]> =
            serde_json::from_value(fixture["repeatedWindows"].clone()).unwrap();
        let mut old = vec![Message::system("system"), Message::user("original request")];
        let mut new = old.clone();
        let mut ordinal = 0;
        let mut old_missing = 0;
        let mut new_missing = 0;
        let mut peak = 0;
        for (turn, sizes) in batches.iter().enumerate() {
            for [prior, repeated] in &repeats {
                if (*repeated >= ordinal) && (*repeated < ordinal + sizes.len()) {
                    let missing = |history: &[Message]| {
                        history.iter().any(|m| {
                            m.tool_call_id.as_deref() == Some(&format!("call-{prior}"))
                                && m.content.contains(CLEARED_MARKER)
                        })
                    };
                    old_missing += usize::from(missing(&old));
                    new_missing += usize::from(missing(&new));
                }
            }
            let mut batch = vec![Message::assistant(format!("batch {turn}"))];
            for size in sizes {
                batch.push(Message::tool_result(
                    format!("call-{ordinal}"),
                    "x".repeat(*size),
                ));
                ordinal += 1;
            }
            old.extend(batch.clone());
            new.extend(batch);
            let cutoff = old.len().saturating_sub(PROTECT_RECENT_MESSAGES).max(1);
            let eligible: usize = old[1..cutoff]
                .iter()
                .filter(|m| is_clearable_tool_result(m))
                .map(|m| estimate_tokens(std::slice::from_ref(m)))
                .sum();
            if estimate_tool_evidence_tokens(&old) >= 64_000 && eligible >= 8_000 {
                for m in &mut old[1..cutoff] {
                    stub_tool_result(m);
                }
            }
            if should_squash_stale_results_with_budget(
                &new,
                "openai",
                "test",
                Some(1_050_000),
                None,
            ) {
                clear_stale_tool_results_with_budget(&mut new, 64_000);
            }
            peak = peak.max(estimate_tool_evidence_tokens(&new));
        }
        assert_eq!(ordinal, 88);
        assert!(
            new_missing <= old_missing,
            "lost repeated windows: {old_missing} -> {new_missing}"
        );
        assert!(peak <= 64_000, "peak evidence {peak}");
        assert_eq!(new[0].content, "system");
        assert_eq!(new[1].content, "original request");
        eprintln!("Captured 88-call shape: lost repeated windows {old_missing} -> {new_missing}; peak retained evidence {peak} tokens (same 64k trigger). Live reread reduction still requires a provider trial.");
    }

    #[test]
    fn glasswork_pro_kimi_uses_its_real_context_window() {
        assert_eq!(
            context_window_tokens("glasswork_pro", "kimi-k2.6"),
            Some(262_144)
        );
        assert_eq!(
            context_window_tokens("glasswork_pro", "moonshotai/kimi-k2.6"),
            Some(262_144)
        );
    }

    #[test]
    fn runtime_window_override_controls_compaction() {
        let messages = vec![Message::user("x".repeat(12_000))];
        assert!(!should_compact(&messages, "ollama", "local-model"));
        assert!(should_compact_with_window(
            &messages,
            "ollama",
            "local-model",
            Some(4_000),
        ));
    }

    #[test]
    fn tool_evidence_budget_is_window_scaled_and_run_configurable() {
        assert_eq!(tool_evidence_budget_tokens(1_000_000, None), 64_000);
        assert_eq!(tool_evidence_budget_tokens(60_000, None), 18_000);
        assert_eq!(tool_evidence_budget_tokens(1_000_000, Some(12_000)), 12_000);
        assert_eq!(tool_evidence_budget_tokens(1_000_000, Some(96_000)), 96_000);
        let mut messages = vec![
            Message::user("Keep this request intact"),
            Message::tool_result("old", "x".repeat(40_000)),
        ];
        messages.extend((0..PROTECT_RECENT_MESSAGES).map(|_| Message::assistant("recent")));
        assert!(!should_squash_stale_results(
            &messages,
            "ollama",
            "test",
            Some(1_000_000)
        ));
        assert!(should_squash_stale_results_with_budget(
            &messages,
            "ollama",
            "test",
            Some(1_000_000),
            Some(12_000)
        ));
        assert_eq!(clear_stale_tool_results(&mut messages), 1);
        assert!(!should_squash_stale_results_with_budget(
            &messages,
            "ollama",
            "test",
            Some(1_000_000),
            Some(12_000)
        ));
    }

    #[test]
    fn recent_read_batches_stay_whole_without_raising_the_evidence_budget() {
        let mut messages = vec![Message::system("system"), Message::user("original request")];
        for turn in 0..8 {
            messages.push(Message::assistant(format!("batch {turn}")));
            for call in 0..12 {
                messages.push(Message::tool_result(
                    format!("{turn}-{call}"),
                    "x".repeat(3_000),
                ));
            }
        }
        let original = messages.clone();
        let cleared = clear_stale_tool_results_with_budget(&mut messages, 64_000);
        assert_eq!(cleared, 72); // Six older batches, not part of either recent batch.
        assert_eq!(messages[0].content, "system");
        assert_eq!(messages[1].content, "original request");
        for (current, before) in messages.iter().zip(&original).rev().take(26) {
            assert_eq!(current.content, before.content);
        }
        assert!(estimate_tool_evidence_tokens(&messages) < 64_000);
        // A single oversized batch cannot pin unbounded evidence merely by
        // being recent. Keep the established ten-message floor, then prune.
        let mut oversized = vec![Message::system("s"), Message::assistant("large batch")];
        oversized
            .extend((0..40).map(|i| Message::tool_result(format!("big-{i}"), "x".repeat(6_000))));
        assert_eq!(
            clear_stale_tool_results_with_budget(&mut oversized, 64_000),
            30
        );
        assert!(estimate_tool_evidence_tokens(&oversized) < 64_000);
    }

    #[test]
    fn stale_squash_fires_at_half_the_compaction_trigger() {
        // Window 60k → reserve max(24k, 6k)=24k → trigger 36k tokens →
        // squash from 18k tokens (~72k chars).
        let window = Some(60_000);
        let below = vec![Message::user("x".repeat(60_000))];
        assert!(!should_squash_stale_results(
            &below,
            "ollama",
            "local-model",
            window
        ));
        let mut above = vec![
            Message::user("x".repeat(60_000)),
            Message::tool_result("stale", "x".repeat(15_000)),
        ];
        above.extend((0..PROTECT_RECENT_MESSAGES).map(|_| Message::assistant("recent")));
        assert!(should_squash_stale_results(
            &above,
            "ollama",
            "local-model",
            window
        ));
        // Above the squash line but still below the full-compaction line.
        assert!(!should_compact_with_window(
            &above,
            "ollama",
            "local-model",
            window
        ));
    }

    #[test]
    fn stale_squash_waits_for_a_window_scaled_batch() {
        for (window, batch_tokens) in [(32_000, 2_000), (60_000, 4_500), (1_000_000, 8_000)] {
            let mut messages = vec![
                Message::user("p".repeat(compaction_trigger_tokens(window) as usize * 2)),
                // Tool messages include four metadata tokens in the estimate.
                Message::tool_result("stale", "x".repeat((batch_tokens - 5) * 3)),
            ];
            messages.extend((0..PROTECT_RECENT_MESSAGES).map(|_| Message::assistant("recent")));
            assert!(estimate_tokens(&messages) >= compaction_trigger_tokens(window) as usize / 2);
            assert!(
                !should_squash_stale_results(&messages, "ollama", "test", Some(window)),
                "a batch one token below the threshold must preserve the cached prefix at {window}"
            );
            messages[1].content.push_str("xxx");
            assert!(should_squash_stale_results(
                &messages,
                "ollama",
                "test",
                Some(window)
            ));
            assert_eq!(clear_stale_tool_results(&mut messages), 1);
            assert!(
                !should_squash_stale_results(&messages, "ollama", "test", Some(window)),
                "already-cleared results must not accumulate another batch"
            );
        }
    }

    #[test]
    fn stale_squash_does_not_count_protected_or_unclearable_messages() {
        let mut messages = vec![
            Message::tool_result("head", "h".repeat(60_000)),
            Message::assistant("p".repeat(60_000)),
            Message::tool_result("small", "é".repeat(TOOL_RESULT_STUB_CHARS)),
            Message::tool_result(
                "cleared",
                format!("{CLEARED_MARKER} {}", "x".repeat(30_000)),
            ),
        ];
        messages.extend(
            (0..PROTECT_RECENT_MESSAGES)
                .map(|i| Message::tool_result(format!("recent-{i}"), "x".repeat(3_000))),
        );
        assert!(
            !should_squash_stale_results(&messages, "ollama", "test", Some(60_000)),
            "only eligible stale tool results count toward a squash batch"
        );
        assert_eq!(clear_stale_tool_results(&mut messages), 0);
        assert!(!should_squash_stale_results(
            &[],
            "ollama",
            "test",
            Some(60_000)
        ));
    }

    #[test]
    fn estimate_tokens_uses_four_chars_per_token() {
        let msgs = vec![Message::user("a".repeat(400))];
        // 400 chars / 4 + 1 message * 4 overhead = 104.
        assert_eq!(estimate_tokens(&msgs), 104);
    }

    #[test]
    fn estimate_tokens_counts_a_flat_1600_per_image() {
        let image = crate::llm::ImageContent {
            media_type: "image/png".to_string(),
            data: "AAAA".to_string(),
        };
        let msgs = vec![Message::user("a".repeat(400)).with_images(vec![image.clone(), image])];
        // 400/4 + 2*1600 + 1 message * 4 overhead = 3304.
        assert_eq!(estimate_tokens(&msgs), 3304);
    }

    #[test]
    fn estimate_tokens_sums_messages() {
        let msgs = vec![Message::user("hello world"), Message::assistant("hi there")];
        // 11/4 + 8/4 + 8 overhead = 2 + 2 + 8 = 12.
        assert_eq!(estimate_tokens(&msgs), 12);
    }

    #[test]
    fn should_compact_below_trigger_returns_false() {
        let msgs = vec![Message::user("short")];
        assert!(!should_compact(&msgs, "openai", "gpt-4o"));
    }

    #[test]
    fn should_compact_above_trigger_returns_true() {
        // 128k window - 24k reserve = 104k tokens trigger,
        // so 104k * 4 = 416k chars to exceed.
        let huge = "x".repeat(440_000);
        let msgs = vec![Message::user(huge)];
        assert!(should_compact(&msgs, "openai", "gpt-4o"));
    }

    #[test]
    fn clear_stale_tool_results_clears_old_keeps_recent_and_is_idempotent() {
        let big = format!("path/to/file.txt\n{}", "x".repeat(2_000));
        let mut msgs = vec![Message::system("sys".to_string())];
        for i in 0..6 {
            msgs.push(Message::assistant(format!("step {i}")));
            msgs.push(Message::tool_result(format!("call-{i}"), big.clone()));
        }
        // 13 messages; last 10 protected -> only indexes 1..3 eligible.
        let cleared = clear_stale_tool_results(&mut msgs);
        assert_eq!(cleared, 1); // exactly one Tool message sits in 1..3
        assert!(msgs[2].content.contains("[tool result cleared"));
        assert!(msgs[2].content.starts_with("path/to/file.txt"));
        // Recent tool results untouched.
        assert!(!msgs[12].content.contains("[tool result cleared"));
        // Idempotent: second pass clears nothing new.
        assert_eq!(clear_stale_tool_results(&mut msgs), 0);
        // Short histories are never touched.
        let mut short = vec![
            Message::system("s".to_string()),
            Message::tool_result("c", big),
        ];
        assert_eq!(clear_stale_tool_results(&mut short), 0);
    }

    /// The oversized-request repair path: size is the axis, not recency —
    /// a 4-message run whose NEWEST tool result is the 300k-token offender
    /// must still shrink (clear_stale_tool_results would no-op on it).
    #[test]
    fn shrink_history_to_estimate_stubs_largest_first_and_stops_at_target() {
        let mut msgs = vec![
            Message::system("head stays"),
            Message::user("audit the workbook"),
            Message::tool_result("a", format!("cheap\n{}", "s".repeat(40))),
            Message::tool_result("b", format!("rows.json\n{}", "L".repeat(40_000))),
            Message::assistant("looked at it"),
            Message::tool_result("c", format!("findings.json\n{}", "M".repeat(20_000))),
        ];

        // Target met after stubbing only the largest result.
        let cleared = shrink_history_to_estimate(&mut msgs, 10_000);
        assert_eq!(cleared, 1);
        assert!(msgs[3].content.contains("[tool result cleared"));
        assert!(msgs[3].content.starts_with("rows.json"));
        assert!(
            !msgs[5].content.contains("[tool result cleared"),
            "second-largest untouched once the target is met"
        );

        // A tighter target takes the next-largest too.
        assert_eq!(shrink_history_to_estimate(&mut msgs, 500), 1);
        assert!(msgs[5].content.contains("[tool result cleared"));

        // Nothing clearable left: an unreachable target terminates with no
        // changes — head, user text, and already-cheap results survive.
        let settled = estimate_tokens(&msgs);
        assert_eq!(shrink_history_to_estimate(&mut msgs, 1), 0);
        assert_eq!(estimate_tokens(&msgs), settled);
        assert_eq!(msgs[0].content, "head stays");
        assert_eq!(msgs[1].content, "audit the workbook");
        assert!(msgs[2].content.starts_with("cheap"));
    }

    /// A pretty-printed check page's first line is `{`, so only the
    /// reference line can carry the cursor the model needs to page on.
    #[test]
    fn stubbed_check_page_keeps_its_cursor() {
        let findings: Vec<_> = (0..100)
            .map(|i| serde_json::json!({"ruleId": "hardcoded_number", "cell": format!("B{i}")}))
            .collect();
        let page = serde_json::to_string_pretty(&serde_json::json!({
            "modelId": "sheet_model_audit",
            "ledgerSeq": 7,
            "findingCount": 240,
            "complete": false,
            "cursor": "7@0:3:5:1",
            "truncatedRuleIds": ["circular_reference"],
            "checkedRules": ["hardcoded_number", "circular_reference"],
            "findings": findings,
        }))
        .unwrap();
        let mut message = Message::tool_result("check", page);
        assert!(stub_tool_result(&mut message));
        let reference: serde_json::Value =
            serde_json::from_str(message.content.lines().nth(1).unwrap()).unwrap();
        assert_eq!(reference["cursor"], "7@0:3:5:1");
        assert_eq!(reference["findingCount"], 240);
        assert_eq!(reference["complete"], false);
        assert_eq!(reference["truncatedRuleIds"][0], "circular_reference");
        assert_eq!(reference["checkedRules"][0], "hardcoded_number");
        assert!(!message.content.contains("\"findings\""));
    }

    #[test]
    fn stubbed_html_table_keeps_source_revision_and_window_without_cells() {
        let payload = serde_json::json!({
            "sourceUrl": "https://example.com/filing", "sourceHash": "table-revision",
            "tableCount": 20,
            "table": {"tableIndex": 7, "rowOffset": 40, "columnOffset": 2,
                "returnedRows": 10, "returnedColumns": 4, "cells": "x".repeat(5000)}
        });
        let mut message =
            Message::tool_result("table", serde_json::to_string_pretty(&payload).unwrap());
        assert!(stub_tool_result(&mut message));
        let reference: serde_json::Value =
            serde_json::from_str(message.content.lines().nth(1).unwrap()).unwrap();
        assert_eq!(reference["sourceHash"], "table-revision");
        assert_eq!(reference["sourceUrl"], "https://example.com/filing");
        assert_eq!(reference["table"]["tableIndex"], 7);
        assert_eq!(reference["table"]["rowOffset"], 40);
        assert_eq!(reference["table"]["returnedRows"], 10);
        assert!(reference["table"].get("cells").is_none());
    }

    #[test]
    fn emergency_shrink_skips_a_nonshrinking_semantic_result() {
        let semantic = serde_json::json!({
            "resultHandle": "h".repeat(500),
            "modelId": "m".repeat(500),
            "snapshotId": "s".repeat(500),
            "ledgerSeq": 1,
        })
        .to_string();
        let mut messages = vec![
            Message::user("original request"),
            Message::tool_result("identity", &semantic),
            Message::tool_result("rows", "x".repeat(1_000)),
        ];
        assert!(!stub_tool_result(&mut messages[1]));
        let target = estimate_tokens(&messages) - 100;
        assert_eq!(shrink_history_to_estimate(&mut messages, target), 1);
        assert_eq!(messages[1].content, semantic);
        assert!(messages[2].content.contains(CLEARED_MARKER));
        assert!(estimate_tokens(&messages) <= target);
    }

    #[test]
    fn unknown_model_uses_default_window() {
        // 104k tokens trigger at the default 128k window.
        let huge = "x".repeat(440_000);
        let msgs = vec![Message::user(huge)];
        assert!(should_compact(&msgs, "made-up-provider", "made-up-model"));
    }

    #[test]
    fn split_for_compaction_returns_empty_middle_when_short() {
        let msgs = vec![Message::system("s"), Message::user("m")];
        let (head, mid, tail) = split_for_compaction(&msgs, 20_000, 20_000);
        assert_eq!(head.len(), 2);
        assert_eq!(mid.len(), 0);
        assert_eq!(tail.len(), 0);
    }

    /// The tail is a token budget, not a message count: small messages
    /// all fit, so only the head-adjacent message is left to summarise.
    #[test]
    fn split_for_compaction_keeps_every_small_message_in_the_tail() {
        let msgs: Vec<Message> = std::iter::once(Message::system("s"))
            .chain((0..9).map(|i| Message::assistant(format!("m{i}"))))
            .collect();
        let (head, mid, tail) = split_for_compaction(&msgs, 20_000, 20_000);
        assert_eq!(head.len(), 1);
        assert_eq!(mid.len(), 1);
        assert_eq!(tail.len(), 8);
    }

    /// R31: every run starts `[system, user]`, and the head keeps both, so
    /// the request survives compaction verbatim instead of dissolving into
    /// the summary.
    #[test]
    fn the_compaction_head_keeps_the_request_beside_the_system_prompt() {
        let mut msgs = vec![Message::system("sys"), Message::user("the task")];
        for i in 0..6 {
            msgs.push(Message::assistant(format!(
                "step {i}: {}",
                "x".repeat(8_000)
            )));
        }
        let (head, mid, _) = split_for_compaction(&msgs, preserve_head_tokens(60_000), 4_000);
        assert_eq!(head.len(), 2);
        assert_eq!(head[1].content, "the task");
        assert!(!mid.is_empty());
    }

    /// A request past the head budget is summarised with the middle: pinning
    /// it would leave the compacted history at the trigger.
    #[test]
    fn an_oversized_request_falls_back_to_a_system_only_head() {
        let msgs = vec![
            Message::system("sys"),
            Message::user("x".repeat(80_000)),
            Message::assistant("ok"),
            Message::assistant("done"),
        ];
        assert!(estimate_tokens(&msgs[..2]) > preserve_head_tokens(60_000));
        assert_eq!(preserve_head_len(&msgs, preserve_head_tokens(60_000)), 1);
    }

    /// A resumed history opens on a summary, not the request: index 1 is
    /// host-authored (or a legacy System summary), so the head stays the
    /// system prompt alone and no older turn is pinned.
    #[test]
    fn a_resumed_history_keeps_a_system_only_head() {
        let msgs = vec![
            Message::system("sys"),
            crate::agent::compactor::summary_message(12, "earlier work"),
            Message::assistant("reading"),
            Message::tool_result("call-1", "rows"),
            Message::user("the new request"),
        ];
        assert_eq!(preserve_head_len(&msgs, preserve_head_tokens(60_000)), 1);
        let legacy = vec![
            Message::system("sys"),
            Message::system("<compacted_history messages_compacted=\"3\">old</compacted_history>"),
            Message::user("the new request"),
        ];
        assert_eq!(preserve_head_len(&legacy, preserve_head_tokens(60_000)), 1);
    }

    /// The regression the message-count tail hid: four big tool results
    /// used to be preserved whatever they weighed. The budget now stops
    /// the tail at the messages that actually fit.
    #[test]
    fn split_for_compaction_stops_the_tail_at_its_token_budget() {
        let big = "x".repeat(8_000); // ~2k tokens each
        let msgs: Vec<Message> = (0..10).map(|_| Message::user(big.clone())).collect();
        let (_, mid, tail) = split_for_compaction(&msgs, 20_000, 4_000);
        assert!(tail.len() <= 2, "tail took {} messages", tail.len());
        assert!(estimate_tokens(tail) <= 4_100);
        assert!(!mid.is_empty());
    }

    /// A tail that opens on a tool result orphans it — its `tool_use`
    /// went into the summary — and Anthropic rejects the request.
    #[test]
    fn split_for_compaction_never_opens_the_tail_on_a_tool_result() {
        let mut msgs = vec![Message::system("s")];
        for i in 0..6 {
            msgs.push(Message::assistant(format!("step {i}")));
            msgs.push(Message::tool_result(format!("call-{i}"), "x".repeat(8_000)));
        }
        let (_, mid, tail) = split_for_compaction(&msgs, 20_000, 4_000);
        assert!(!matches!(
            tail.first().map(|m| &m.role),
            Some(MessageRole::Tool)
        ));
        assert!(!mid.is_empty());
    }

    #[test]
    fn compaction_triggers_on_a_reserve_not_a_fixed_fraction() {
        // 200k window keeps a 24k reserve -> fires at 176k, not 150k.
        assert_eq!(compaction_trigger_tokens(200_000), 176_000);
        // Large windows scale the reserve with the window.
        assert_eq!(compaction_trigger_tokens(1_000_000), 900_000);
        // Tiny windows clamp to half, so compaction still happens.
        assert_eq!(compaction_trigger_tokens(8_000), 4_000);
    }

    #[test]
    fn estimate_tokens_counts_tool_call_arguments() {
        let call = crate::llm::ToolCall {
            id: "c1".to_string(),
            function: crate::llm::ToolCallFunction {
                name: "spreadsheet_edit".to_string(),
                arguments: "x".repeat(4_000),
            },
        };
        let with_args = Message::assistant_with_tool_calls("", vec![call]);
        // 4000 chars of arguments + the tool name -> ~1004 tokens, not 4.
        assert!(estimate_tokens(&[with_args]) > 1_000);
    }
}
