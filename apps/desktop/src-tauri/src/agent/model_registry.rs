use serde::{Deserialize, Serialize};

use crate::llm::Usage;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BenchmarkScore {
    pub benchmark: String,
    #[serde(default)]
    pub score: Option<f64>,
    #[serde(default)]
    pub rank: Option<u32>,
    #[serde(default)]
    pub measured_at: Option<String>,
    #[serde(default)]
    pub source_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ModelCard {
    pub provider_type: String,
    pub model: String,
    pub display_name: String,
    pub family: String,
    #[serde(default)]
    pub quality_rank: Option<u32>,
    #[serde(default)]
    pub size: Option<String>,
    #[serde(default)]
    pub context_window_tokens: Option<u32>,
    #[serde(default)]
    pub input_cost_per_million_tokens: Option<f64>,
    #[serde(default)]
    pub output_cost_per_million_tokens: Option<f64>,
    #[serde(default)]
    pub observed_median_latency_ms: Option<u32>,
    #[serde(default)]
    pub observed_success_rate: Option<f64>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub benchmark_scores: Vec<BenchmarkScore>,
}

/// The model that should summarise history for a run on
/// `(provider_type, model)`, when a cheaper same-provider model exists.
///
/// Summarising a transcript is not frontier work, and the compactor runs
/// on the longest, most expensive histories in the product. Same provider
/// and same key, so no new credentials are involved; `None` means keep the
/// run's own model. Callers must fall back to the run model if the cheap
/// one errors — the key may not have access to it.
pub fn summarizer_model(provider_type: &str, model: &str) -> Option<&'static str> {
    let cheaper = match provider_type {
        "anthropic" => "claude-haiku-4-5-20251001",
        "openai" => "gpt-5.4-mini",
        "google" => "gemini-2.5-flash-lite",
        "groq" => "openai/gpt-oss-20b",
        _ => return None,
    };
    (cheaper != model).then_some(cheaper)
}

/// Per-million-token cost for a given (provider, model). Returns
/// `Some((input_usd_per_million, output_usd_per_million))` when the
/// pair is known. Used for metering and checked against verified transport
/// tariffs for strict admission. Unknown models return None, never a zero
/// price; a configured product allowance refuses unpriced transports.
///
/// GlassRouter owns rate metadata in the generated catalog. OpenRouter
/// bindings intentionally omit rates because its backend choice can vary.
pub fn known_costs(provider_type: &str, model: &str) -> Option<(f64, f64)> {
    let facts = crate::model_catalog::model_facts(provider_type, model)?;
    Some((
        facts.input_cost_per_million_tokens?,
        facts.output_cost_per_million_tokens?,
    ))
}

/// Anthropic prices prompt-cache traffic off the input rate. A write is
/// 1.25× for the 5-minute entries
/// `CacheControl::ephemeral` asks for (1-hour entries would be 2×).
const ANTHROPIC_CACHE_WRITE_RATE: f64 = 1.25;

// Explicit model families: unknown future models retain the conservative 0.1 rate.
// https://platform.claude.com/docs/en/about-claude/pricing
fn anthropic_cache_read_rate(model: &str) -> f64 {
    let model = model.strip_prefix("anthropic/").unwrap_or(model);
    for (family, rate) in [
        ("claude-fable-5-1", 0.025),
        ("claude-mythos-5-1", 0.025),
        ("claude-opus-5-5", 0.05),
        ("claude-sonnet-5-5", 0.05),
    ] {
        if model == family
            || model
                .strip_prefix(family)
                .is_some_and(|suffix| suffix.starts_with('-'))
        {
            return rate;
        }
    }
    0.1
}

/// Compute per-call cost from a response's token usage.
/// Returns `None` for unknown models so the caller can sum without
/// double-counting unrecognised providers.
///
/// Other providers' cached tokens stay at the full input rate: their
/// discounts vary by model, and full rate can only overstate spend.
pub fn compute_cost_usd(provider_type: &str, model: &str, usage: &Usage) -> Option<f64> {
    let (mut input_per_m, mut output_per_m) = known_costs(provider_type, model)?;
    // The direct OpenAI Standard tier prices the full request, not just
    // tokens over the threshold. Do not apply it to OpenRouter or managed routes.
    if provider_type == "openai"
        && matches!(model, "gpt-5.6-sol" | "openai/gpt-5.6-sol")
        && crate::llm::sol_is_long_context(u64::from(usage.prompt_tokens))
    {
        input_per_m *= 2.0;
        output_per_m *= 1.5;
    }
    let (read, write) = match provider_type {
        "anthropic" => (
            usage.cached_prompt_tokens.unwrap_or(0),
            usage.cache_write_prompt_tokens.unwrap_or(0),
        ),
        _ => (0, 0),
    };
    let uncached = usage
        .prompt_tokens
        .saturating_sub(read)
        .saturating_sub(write);
    let input_tokens = uncached as f64
        + read as f64 * anthropic_cache_read_rate(model)
        + write as f64 * ANTHROPIC_CACHE_WRITE_RATE;
    let input = (input_tokens / 1_000_000.0) * input_per_m;
    let output = (usage.completion_tokens as f64 / 1_000_000.0) * output_per_m;
    Some(input + output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_costs_includes_major_providers() {
        assert!(known_costs("anthropic", "claude-opus-4-7").is_some());
        assert!(known_costs("openai", "gpt-4o").is_some());
        assert!(known_costs("google", "gemini-2.5-flash").is_some());
    }

    #[test]
    fn unknown_model_returns_none() {
        assert!(known_costs("anthropic", "claude-no-such-model").is_none());
        assert!(known_costs("custom", "self-hosted").is_none());
    }

    fn usage(prompt: u32, completion: u32, read: Option<u32>, write: Option<u32>) -> Usage {
        Usage {
            prompt_tokens: prompt,
            completion_tokens: completion,
            total_tokens: prompt + completion,
            cached_prompt_tokens: read,
            cache_write_prompt_tokens: write,
        }
    }

    #[test]
    fn compute_cost_usd_combines_input_and_output_rates() {
        // Sonnet 4.6: $3 / $15 per million.
        // 1,000 prompt + 500 completion =>
        //   (1000 / 1_000_000) * 3.00  = $0.003
        //   (500  / 1_000_000) * 15.00 = $0.0075
        //   total                      = $0.0105
        let cost = compute_cost_usd(
            "anthropic",
            "claude-sonnet-4-6",
            &usage(1_000, 500, None, None),
        )
        .unwrap();
        assert!((cost - 0.0105).abs() < 1e-6, "cost was {cost}");
    }

    #[test]
    fn direct_sol_uses_standard_full_request_context_tier() {
        for (input, expected) in [(272_000, 1.66), (272_001, 3.17001), (300_000, 3.45)] {
            let cost = compute_cost_usd("openai", "gpt-5.6-sol", &usage(input, 10_000, None, None))
                .unwrap();
            assert!((cost - expected).abs() < 1e-9, "cost was {cost}");
        }
        assert!(compute_cost_usd(
            "openrouter",
            "openai/gpt-5.6-sol",
            &usage(300_000, 10_000, None, None),
        )
        .is_none());
    }

    #[test]
    fn anthropic_cache_reads_and_writes_are_priced_at_cache_rates() {
        // Sonnet 4.6: $3 input, $0.30 cache read, $3.75 5-minute write,
        // $15 output per million. A 103,000-token prompt of 100,000 read,
        // 2,000 written and 1,000 uncached, with 1,000 completion =>
        //   100_000 * 0.30 / 1M = $0.030
        //     2_000 * 3.75 / 1M = $0.0075
        //     1_000 * 3.00 / 1M = $0.003
        //     1_000 * 15.0 / 1M = $0.015
        //   total               = $0.0555
        let cost = compute_cost_usd(
            "anthropic",
            "claude-sonnet-4-6",
            &usage(103_000, 1_000, Some(100_000), Some(2_000)),
        )
        .unwrap();
        assert!((cost - 0.0555).abs() < 1e-9, "cost was {cost}");
    }

    #[test]
    fn other_providers_cached_tokens_stay_at_the_full_input_rate() {
        let full = compute_cost_usd("openai", "gpt-4o", &usage(1_000, 100, None, None)).unwrap();
        let cached =
            compute_cost_usd("openai", "gpt-4o", &usage(1_000, 100, Some(800), None)).unwrap();
        assert_eq!(cached, full);
    }

    #[test]
    fn newer_anthropic_cache_rates_are_model_specific() {
        for (model, expected) in [
            ("claude-fable-5-1", 0.025),
            ("claude-mythos-5-1", 0.025),
            ("claude-opus-5-5", 0.05),
            ("anthropic/claude-sonnet-5-5", 0.05),
            ("claude-sonnet-5-5-20261001", 0.05),
            ("claude-sonnet-5-50", 0.1),
            ("claude-sonnet-4-6", 0.1),
        ] {
            assert_eq!(anthropic_cache_read_rate(model), expected, "{model}");
        }
        let cost = compute_cost_usd(
            "anthropic",
            "claude-sonnet-5-5",
            &usage(1_000_000, 0, Some(1_000_000), None),
        )
        .unwrap();
        assert!((cost - 0.1).abs() < 1e-9);
    }

    #[test]
    fn openrouter_returns_none_to_avoid_double_counting() {
        assert!(known_costs("openrouter", "anthropic/claude-sonnet-4.5").is_none());
    }
}
