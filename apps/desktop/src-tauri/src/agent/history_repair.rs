//! Repairing a history the provider refuses to accept.
//!
//! Most model-turn failures are transient — a dropped stream, a 503 — and
//! resending the same payload is exactly right. Some are not: when the
//! provider rejects the SHAPE of the conversation, resending it byte for
//! byte is guaranteed to fail again, and a long run dies holding work it
//! already finished.
//!
//! This module classifies those rejections and repairs what it can. It is
//! deliberately narrow: two failure modes with evidence behind them, no
//! strategy registry. A repair is never silent — the caller reports it — so
//! a genuine adapter bug surfaces as a warning instead of hiding inside an
//! automatic recovery.

use crate::llm::{Message, MessageRole};

/// A provider rejection this module knows how to act on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderRejection {
    /// An assistant turn declared tool calls that no tool message answers.
    /// The OpenAI dialect requires the answers to follow their assistant
    /// message unbroken; Moonshot names the unanswered ids.
    UnansweredToolCalls,
    /// One request larger than the provider's per-minute (or per-request)
    /// token ceiling — "Limit 400000, Requested 500713". Waiting cannot fix
    /// it; the repair shrinks the payload once and the caller retries once.
    /// A transient rolling-window exhaustion (Requested <= Limit) is NOT
    /// this: it classifies as `None` and retries unchanged with backoff.
    OversizedRequest {
        limit: Option<u64>,
        requested: Option<u64>,
    },
    /// The request exceeded the model's context window — the estimator
    /// undercounted, so compaction never triggered.
    OversizedContext,
}

/// Classify a provider error. `None` means "not a shape problem" and the
/// caller should retry unchanged, which is the right move for a transient
/// failure.
pub fn classify_rejection(error: &str) -> Option<ProviderRejection> {
    let error = error.to_ascii_lowercase();
    let unanswered = error.contains("did not have response")
        || error.contains("must be followed by tool messages")
        // The Responses surface's wording for the same structural rejection.
        || error.contains("no tool output found for function call")
        // The adapter's own pre-flight invariant, caught before the network.
        || error.contains("no adjacent tool message answers");
    if unanswered {
        return Some(ProviderRejection::UnansweredToolCalls);
    }
    if crate::llm::is_oversized_request_error(&error) {
        let (limit, requested) = crate::llm::parse_rate_limit_numbers(&error);
        return Some(ProviderRejection::OversizedRequest { limit, requested });
    }
    let oversized = error.contains("context_length_exceeded")
        || error.contains("maximum context")
        || error.contains("context length")
        // The Responses surface says "exceeds the context window".
        || error.contains("context window")
        || error.contains("prompt is too long")
        || error.contains("too many tokens");
    oversized.then_some(ProviderRejection::OversizedContext)
}

/// Estimator-space shrink target after an oversized-request rejection.
///
/// The provider counted `requested` REAL tokens for a history our estimator
/// sized at `estimated` — that ratio calibrates the estimator against this
/// exact payload (dense JSON tokenizes worse than the chars/4 rule, so the
/// estimator undercounts precisely the histories that hit this error). The
/// 85%-of-limit target is computed in provider space and mapped back
/// through the ratio. Without parseable numbers, halve the estimate.
pub fn oversized_request_shrink_target(
    estimated: usize,
    limit: Option<u64>,
    requested: Option<u64>,
) -> usize {
    let fallback = (estimated / 2).max(1);
    match (limit, requested) {
        (Some(limit), Some(requested)) if requested > 0 => {
            let target = (limit as u128) * 85 / 100 * (estimated as u128) / (requested as u128);
            usize::try_from(target)
                .unwrap_or(fallback)
                .min(estimated.saturating_sub(1))
                .max(1)
        }
        _ => fallback,
    }
}

/// Text left in place of a tool result that never made it into history.
/// Names itself so the model treats the step as unfinished rather than as
/// evidence of anything.
const MISSING_RESULT: &str =
    "[no result recorded for this tool call — the run could not recover it; \
     re-run the tool if its output still matters]";

/// Give every unanswered tool call an explicit result, so the assistant turn
/// satisfies the provider's contract on the retry.
///
/// Returns how many stubs were inserted. Stubs land at the end of the run of
/// tool messages that already answer that turn, which is where a real result
/// would have gone.
pub fn answer_orphaned_tool_calls(history: &mut Vec<Message>) -> usize {
    let mut repaired = 0;
    let mut index = 0;
    while index < history.len() {
        let Some(call_ids) = history[index]
            .tool_calls
            .as_ref()
            .filter(|calls| !calls.is_empty())
            .map(|calls| {
                calls
                    .iter()
                    .map(|call| call.id.clone())
                    .collect::<Vec<String>>()
            })
        else {
            index += 1;
            continue;
        };

        // Walk the run of tool replies that follows, collecting the ids it
        // answers. The run ends at the first message of any other role.
        let mut answered: Vec<String> = Vec::new();
        let mut after = index + 1;
        while after < history.len() && matches!(history[after].role, MessageRole::Tool) {
            if let Some(id) = history[after].tool_call_id.as_deref() {
                answered.push(id.to_string());
            }
            after += 1;
        }

        let missing: Vec<String> = call_ids
            .into_iter()
            .filter(|id| !answered.contains(id))
            .collect();
        for id in missing {
            history.insert(after, Message::tool_result(id, MISSING_RESULT));
            after += 1;
            repaired += 1;
        }
        index = after.max(index + 1);
    }
    repaired
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{ToolCall, ToolCallFunction};

    fn call(id: &str) -> ToolCall {
        ToolCall {
            id: id.to_string(),
            function: ToolCallFunction {
                name: "inspect".to_string(),
                arguments: "{}".to_string(),
            },
        }
    }

    #[test]
    fn classifies_the_rejections_it_can_act_on() {
        // Verbatim from the 2026-08-03 mortgage run.
        assert_eq!(
            classify_rejection(
                "Kimi (Moonshot) API error: Invalid request: an assistant message with \
                 'tool_calls' must be followed by tool messages responding to each \
                 'tool_call_id'. The following tool_call_ids did not have response \
                 messages: inspect:36"
            ),
            Some(ProviderRejection::UnansweredToolCalls)
        );
        assert_eq!(
            classify_rejection("This model's maximum context length is 128000 tokens"),
            Some(ProviderRejection::OversizedContext)
        );
        // A transient failure must retry unchanged, not get "repaired".
        assert_eq!(classify_rejection("503 Service Unavailable"), None);
    }

    /// Verbatim shape from the 2026-08-19 FEVR run: one request larger than
    /// the per-minute budget. It must classify as OversizedRequest with the
    /// provider's own numbers — while a rolling-window exhaustion (Requested
    /// well under Limit) stays `None` and retries unchanged with backoff.
    #[test]
    fn oversized_requests_classify_with_numbers_and_transient_limits_do_not() {
        assert_eq!(
            classify_rejection(
                "OpenAI API error: Request too large for gpt-5.5 (for limit \
                 gpt-5.5-long-context) in organization org-6GYeprHTNe7YTHxZv1NktGYF \
                 on tokens per min (TPM): Limit 400000, Requested 500713. The input \
                 or output tokens must be reduced in order to run successfully."
            ),
            Some(ProviderRejection::OversizedRequest {
                limit: Some(400_000),
                requested: Some(500_713),
            })
        );
        assert_eq!(
            classify_rejection(
                "Rate limit reached for gpt-4o in organization org-x on tokens per \
                 min (TPM): Limit 30000, Used 29500, Requested 800."
            ),
            None
        );
    }

    #[test]
    fn shrink_target_is_calibrated_by_the_providers_own_count() {
        // The provider counted 500,713 real tokens for a history the chars/4
        // estimator sized at 350,000. Target = 85% of the 400k limit, mapped
        // into estimator space through that ratio: ~237k.
        let target = oversized_request_shrink_target(350_000, Some(400_000), Some(500_713));
        assert!(
            (230_000..245_000).contains(&target),
            "calibrated target out of range: {target}"
        );
        // Without parseable numbers: halve the estimate.
        assert_eq!(oversized_request_shrink_target(100_000, None, None), 50_000);
        // The target always sits strictly below the current estimate.
        assert!(oversized_request_shrink_target(10, Some(100), Some(101)) < 10);
    }

    #[test]
    fn stubs_land_after_the_replies_that_did_arrive() {
        let mut history = vec![
            Message::user("build it"),
            Message::assistant_with_tool_calls(
                String::new(),
                vec![call("inspect:35"), call("inspect:36")],
            ),
            Message::tool_result("inspect:35", "rendered"),
        ];

        assert_eq!(answer_orphaned_tool_calls(&mut history), 1);
        assert_eq!(history.len(), 4);
        assert!(matches!(history[3].role, MessageRole::Tool));
        assert_eq!(history[3].tool_call_id.as_deref(), Some("inspect:36"));
        assert!(history[3].content.contains("no result recorded"));

        // Idempotent: a repaired history needs no second pass.
        assert_eq!(answer_orphaned_tool_calls(&mut history), 0);
    }

    #[test]
    fn an_answered_turn_is_left_alone() {
        let mut history = vec![
            Message::assistant_with_tool_calls(String::new(), vec![call("a"), call("b")]),
            Message::tool_result("a", "ok"),
            Message::tool_result("b", "ok"),
            Message::user("next"),
        ];
        let before = history.len();
        assert_eq!(answer_orphaned_tool_calls(&mut history), 0);
        assert_eq!(history.len(), before);
    }
}
