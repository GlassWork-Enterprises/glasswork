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
    crate::model_catalog::summarizer_model(provider_type).filter(|cheaper| *cheaper != model)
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
    let pricing = crate::model_catalog::model_facts(provider_type, model)?.pricing?;
    Some(pricing.rates(0))
}

/// Compute per-call cost from a response's token usage.
/// Returns `None` for unknown models so the caller can sum without
/// double-counting unrecognised providers.
///
/// Long-prompt and cached-token rates come from the catalog. Where it gives
/// no cache rate, cached tokens stay at the full input rate, which can only
/// overstate spend.
pub fn compute_cost_usd(provider_type: &str, model: &str, usage: &Usage) -> Option<f64> {
    let pricing = crate::model_catalog::model_facts(provider_type, model)?.pricing?;
    let (input_per_m, output_per_m) = pricing.rates(u64::from(usage.prompt_tokens));
    let read = usage.cached_prompt_tokens.unwrap_or(0);
    let write = usage.cache_write_prompt_tokens.unwrap_or(0);
    let uncached = usage
        .prompt_tokens
        .saturating_sub(read)
        .saturating_sub(write);
    let input_tokens = uncached as f64
        + read as f64 * pricing.cache_read_multiplier.unwrap_or(1.0)
        + write as f64 * pricing.cache_write_multiplier.unwrap_or(1.0);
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
    fn anthropic_cache_rates_are_model_specific() {
        // A million cached tokens cost the model's own cache-read rate.
        for (model, expected) in [
            ("claude-fable-5-2", 0.2),
            ("claude-opus-5-6", 0.2),
            ("claude-sonnet-5-5", 0.1),
            ("claude-sonnet-4-6", 0.3),
        ] {
            let cost = compute_cost_usd(
                "anthropic",
                model,
                &usage(1_000_000, 0, Some(1_000_000), None),
            )
            .unwrap();
            assert!((cost - expected).abs() < 1e-9, "{model} cost {cost}");
        }
    }

    /// Every priced Anthropic model says what its cached tokens cost; a
    /// missing write rate would understate spend.
    #[test]
    fn every_priced_anthropic_model_has_cache_rates() {
        for model in crate::model_catalog::models_for_provider("anthropic") {
            let pricing = crate::model_catalog::model_facts("anthropic", &model.id)
                .and_then(|facts| facts.pricing)
                .unwrap_or_else(|| panic!("{} has no price", model.id));
            assert!(pricing.cache_read_multiplier.is_some(), "{}", model.id);
            assert!(pricing.cache_write_multiplier.is_some(), "{}", model.id);
        }
    }

    #[test]
    fn openrouter_returns_none_to_avoid_double_counting() {
        assert!(known_costs("openrouter", "anthropic/claude-sonnet-4.5").is_none());
    }
}
