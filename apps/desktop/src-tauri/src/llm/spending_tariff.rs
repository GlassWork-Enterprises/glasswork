//! Strict spending limits over the catalog's verified prices.
//!
//! An ordinary catalog price never grants admission. GlassRouter marks a
//! binding `strict_pricing` after reading the provider's pricing and caching
//! pages, and dates how long that reading holds; a model without the mark,
//! or past its date, is refused. To refresh one, follow "What the Catalog
//! Tells GlassWork" in GlassRouter's `docs/MODELS.md`.
//!
//! `explicit_cache_only` models charge for automatic cache writes, so their
//! requests use explicit-only caching with zero breakpoints: no cache writes,
//! no assumed cache hits. A long-context tier applies to the full request.
//!
//! Release preflight runs `every_tariff_outlives_a_release_built_today`, so
//! a build cannot ship a price about to lapse.
use crate::model_catalog::{model_facts, Pricing};
use serde_json::{json, Value};

#[derive(Clone, Copy, Debug)]
pub(super) struct Tariff {
    /// The verified short-context rates, in nano-USD per token.
    pub base_input: i64,
    pub base_output: i64,
    pricing: Pricing,
    context: u64,
    output: u32,
    explicit_cache_only: bool,
}

/// USD per million tokens as nano-USD per token, never rounded down.
pub(super) fn nano_per_token(usd_per_million: f64) -> i64 {
    (usd_per_million * 1000.0).ceil() as i64
}

/// `YYYY-MM-DD` as `yyyymmdd`.
fn day(date: &str) -> Option<u32> {
    date.replace('-', "").parse().ok()
}

const UNVERIFIED: &str =
    "The selected model has no verified strict spending tariff; no request was sent.";

pub(super) fn verified(model: &str, today_utc: u32) -> Result<Tariff, &'static str> {
    // The exact id only: the catalog also resolves aliases, which may price
    // differently.
    let facts = model_facts("openai", model)
        .filter(|facts| facts.model_id == model)
        .ok_or(UNVERIFIED)?;
    verify_facts(facts, today_utc)
}

fn verify_facts(
    facts: crate::model_catalog::ModelFacts,
    today_utc: u32,
) -> Result<Tariff, &'static str> {
    let (Some(strict), Some(pricing), Some(output)) =
        (facts.strict_pricing, facts.pricing, facts.max_output_tokens)
    else {
        return Err(UNVERIFIED);
    };
    if strict.long_context != pricing.long_context {
        return Err("Model catalog and verified long-context tariff disagree; refresh pricing before generation.");
    }
    let current = day(&strict.verified_from)
        .zip(day(&strict.verified_until))
        .is_some_and(|(from, until)| (from..until).contains(&today_utc));
    if !current {
        return Err("Verified product pricing needs refresh before another budgeted request.");
    }
    Ok(Tariff {
        base_input: nano_per_token(strict.input_usd_per_million_tokens),
        base_output: nano_per_token(strict.output_usd_per_million_tokens),
        pricing,
        context: u64::from(facts.context_window_tokens),
        output,
        explicit_cache_only: strict.explicit_cache_only,
    })
}

/// A day on which every verified price is current, so tests of the wire and
/// the ledger do not depend on the date they run.
#[cfg(test)]
pub(super) fn verified_day() -> u32 {
    crate::model_catalog::strictly_priced_openai_models()
        .iter()
        .filter_map(|(_, strict)| day(&strict.verified_from))
        .max()
        .expect("the catalog verifies at least one price")
}

impl Tariff {
    /// Nano-USD per input and output token for a request of this size.
    pub fn rates(self, input: u64) -> (i64, i64) {
        let (input_rate, output_rate) = self.pricing.rates(input);
        (nano_per_token(input_rate), nano_per_token(output_rate))
    }
    pub fn output_cap(self, input: u64, requested: u32) -> Result<u32, &'static str> {
        let remaining = self
            .context
            .checked_sub(input)
            .ok_or("Exact input exceeds the verified context window.")?;
        let cap = u64::from(requested.min(self.output)).min(remaining);
        if cap < 16 {
            return Err("Verified context/output allowance cannot fit the provider minimum.");
        }
        Ok(cap as u32)
    }
    pub fn prepare(self, body: &mut Value) -> Result<(), &'static str> {
        let fields = body.as_object().ok_or("Invalid generation request.")?;
        for field in fields.keys() {
            if !matches!(
                field.as_str(),
                "model"
                    | "input"
                    | "tools"
                    | "tool_choice"
                    | "parallel_tool_calls"
                    | "max_output_tokens"
                    | "reasoning"
                    | "text"
                    | "store"
                    | "include"
                    | "stream"
                    | "instructions"
                    | "service_tier"
                    | "prompt_cache_options"
            ) {
                return Err(
                    "This request modifier has no verified spending contract; no request was sent.",
                );
            }
        }
        if body.get("service_tier").is_some_and(|v| v != "default") {
            return Err("Only standard service-tier pricing is bounded; no request was sent.");
        }
        if body["tools"]
            .as_array()
            .is_some_and(|tools| tools.iter().any(|tool| tool["type"] != "function"))
        {
            return Err("Strict spending permits only local function tools; hosted-tool fees are unbounded.");
        }
        if body["input"].as_array().is_some_and(|items| {
            items.iter().any(|item| {
                item["content"].as_array().is_some_and(|parts| {
                    parts
                        .iter()
                        .any(|part| part["type"] != "input_text" && part["type"] != "output_text")
                })
            })
        }) {
            return Err("Multimodal spending is not yet bounded; no request was sent.");
        }
        if let Some(reasoning) = body.get("reasoning") {
            let options = reasoning.as_object().ok_or("Invalid reasoning options.")?;
            if options
                .keys()
                .any(|key| !matches!(key.as_str(), "effort" | "summary" | "context"))
                || options.get("effort").is_some_and(|value| {
                    !matches!(
                        value.as_str(),
                        Some("none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max")
                    )
                })
            {
                return Err("This reasoning mode has no verified standard spending contract.");
            }
        }
        if has_breakpoint(body) {
            return Err(
                "Cache breakpoints are not admitted by this no-cache-write spending contract.",
            );
        }
        if self.explicit_cache_only {
            let explicit = json!({"mode":"explicit"});
            if body
                .get("prompt_cache_options")
                .is_some_and(|v| v != &explicit)
            {
                return Err(
                    "Only explicit-only caching without breakpoints is bounded for this model.",
                );
            }
            body["prompt_cache_options"] = explicit;
        } else if body.get("prompt_cache_options").is_some() {
            return Err("These cache options are not supported by this model's verified tariff.");
        }
        body["service_tier"] = json!("default");
        Ok(())
    }
}
fn has_breakpoint(v: &Value) -> bool {
    match v {
        Value::Object(m) => {
            m.contains_key("prompt_cache_breakpoint") || m.values().any(has_breakpoint)
        }
        Value::Array(a) => a.iter().any(has_breakpoint),
        _ => false,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn sol() -> Tariff {
        verified("gpt-5.6-sol", verified_day()).unwrap()
    }
    fn body() -> Value {
        json!({"model":"gpt-5.6-sol","input":[{"role":"user","content":[{"type":"input_text","text":"synthetic"}]}],"max_output_tokens":128000})
    }
    #[test]
    fn every_strict_model_refuses_unverified_tier_changes() {
        use crate::model_catalog::LongContextPricing;
        for (model, _) in crate::model_catalog::strictly_priced_openai_models() {
            let facts = model_facts("openai", &model).unwrap();
            let tier = facts.pricing.unwrap().long_context;
            let sample = tier.unwrap_or(LongContextPricing {
                threshold_tokens: 100,
                input_usd_per_million_tokens: 1.,
                output_usd_per_million_tokens: 2.,
            });
            for changed in [
                tier,
                None,
                Some(LongContextPricing {
                    threshold_tokens: sample.threshold_tokens + 1,
                    ..sample
                }),
                Some(LongContextPricing {
                    input_usd_per_million_tokens: 0.,
                    ..sample
                }),
                Some(LongContextPricing {
                    output_usd_per_million_tokens: 0.,
                    ..sample
                }),
            ] {
                let mut edited = facts.clone();
                edited.pricing.as_mut().unwrap().long_context = changed;
                assert_eq!(
                    verify_facts(edited, verified_day()).is_ok(),
                    tier == changed,
                    "{model} {changed:?}"
                );
            }
        }
    }
    #[test]
    fn exact_tier_boundary() {
        assert_eq!(sol().rates(272000), (5000, 30000));
        assert_eq!(sol().rates(272001), (10000, 45000));
    }
    #[test]
    fn tier_is_full_request() {
        let (i, o) = sol().rates(300000);
        assert_eq!(300000 * i + 128000 * o, 8_760_000_000);
    }
    #[test]
    fn a_price_is_refused_outside_its_verified_dates() {
        let models = crate::model_catalog::strictly_priced_openai_models();
        assert!(!models.is_empty());
        for (model, strict) in models {
            let from = day(&strict.verified_from).unwrap();
            let until = day(&strict.verified_until).unwrap();
            assert!(verified(&model, from - 1).is_err(), "{model}");
            assert!(verified(&model, from).is_ok(), "{model}");
            assert!(verified(&model, until).is_err(), "{model}");
        }
    }
    /// The release gate, not a unit test: it reads the real date, so
    /// release preflight runs it by name (`--ignored`) and the ordinary
    /// suite, which pins its clock, never depends on the day it runs.
    #[test]
    #[ignore = "release gate: run by release preflight against today's date"]
    fn every_tariff_outlives_a_release_built_today() {
        const RELEASE_WINDOW_DAYS: i64 = 7;
        let through = (chrono::Utc::now() + chrono::Duration::days(RELEASE_WINDOW_DAYS))
            .format("%Y%m%d")
            .to_string()
            .parse::<u32>()
            .unwrap();
        let lapsing: Vec<_> = crate::model_catalog::strictly_priced_openai_models()
            .into_iter()
            .filter(|(_, strict)| day(&strict.verified_until).unwrap() <= through)
            .map(|(model, strict)| format!("{model} (expires {})", strict.verified_until))
            .collect();
        assert!(
            lapsing.is_empty(),
            "these verified tariffs lapse within {RELEASE_WINDOW_DAYS} days of this build; \
             refresh them in GlassRouter (docs/MODELS.md, What the Catalog Tells GlassWork) \
             and import its catalog: {lapsing:?}"
        );
    }
    #[test]
    fn no_alias_or_pro_inference() {
        for m in [
            "gpt-5.6",
            "gpt-5.6-sol-pro",
            "gpt-5.6-sol-unknown",
            "openai/gpt-5.6-sol",
            "gpt-5.5",
            "kimi-k2.6",
        ] {
            assert!(verified(m, verified_day()).is_err());
        }
    }
    #[test]
    fn bounded_output_and_context() {
        assert_eq!(sol().output_cap(1, 200000).unwrap(), 128000);
        assert_eq!(sol().output_cap(1049984, 128000).unwrap(), 16);
        assert!(sol().output_cap(1049985, 128000).is_err());
        assert!(sol().output_cap(u64::MAX, 128000).is_err());
        assert!(sol().output_cap(1, 15).is_err());
    }
    #[test]
    fn explicit_without_breakpoints() {
        let mut b = body();
        sol().prepare(&mut b).unwrap();
        assert_eq!(b["prompt_cache_options"], json!({"mode":"explicit"}));
        assert_eq!(b["service_tier"], "default");
        sol().prepare(&mut b).unwrap();
    }
    #[test]
    fn cache_modifiers_refused() {
        for v in [
            json!({"mode":"implicit"}),
            json!({"mode":"explicit","ttl":"12h"}),
            json!({"mode":"explicit","ttl":"30m"}),
        ] {
            let mut b = body();
            b["prompt_cache_options"] = v;
            assert!(sol().prepare(&mut b).is_err());
        }
    }
    #[test]
    fn nested_breakpoint_refused() {
        let mut b = body();
        b["input"][0]["content"][0]["prompt_cache_breakpoint"] = json!({"mode":"explicit"});
        assert!(sol().prepare(&mut b).is_err());
    }
    #[test]
    fn tiers_and_other_modifiers_refused() {
        for (k, v) in [
            ("service_tier", json!("priority")),
            ("service_tier", json!("auto")),
            ("background", json!(true)),
            ("region", json!("us")),
            ("prompt", json!({"id":"remote"})),
            ("previous_response_id", json!("remote")),
            ("prompt_cache_retention", json!("24h")),
            ("additional_tools", json!([])),
        ] {
            let mut b = body();
            b[k] = v;
            assert!(sol().prepare(&mut b).is_err(), "{k}");
        }
    }
    #[test]
    fn hosted_tools_and_images_refused() {
        for tool in ["web_search", "code_interpreter", "image_generation"] {
            let mut b = body();
            b["tools"] = json!([{"type":tool}]);
            assert!(sol().prepare(&mut b).is_err());
        }
        let mut b = body();
        b["input"][0]["content"][0] = json!({"type":"input_image","image_url":"synthetic"});
        assert!(sol().prepare(&mut b).is_err());
    }
    #[test]
    fn pro_reasoning_modifiers_refused() {
        for value in [json!({"effort":"pro"}), json!({"mode":"pro"}), json!("pro")] {
            let mut b = body();
            b["reasoning"] = value;
            assert!(sol().prepare(&mut b).is_err());
        }
    }
    #[test]
    fn function_tools_preserved() {
        let mut b = body();
        b["tools"] = json!([{"type":"function","name":"inspect","parameters":{"type":"object"}}]);
        let original = b["tools"].clone();
        sol().prepare(&mut b).unwrap();
        assert_eq!(b["tools"], original);
    }
    #[test]
    fn a_model_without_paid_cache_writes_keeps_its_cache_options_unset() {
        let t = verified("gpt-5.4-mini", verified_day()).unwrap();
        assert_eq!(t.rates(100), (750, 4500));
        let mut b = body();
        t.prepare(&mut b).unwrap();
        assert!(b.get("prompt_cache_options").is_none());
    }
}
