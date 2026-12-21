//! Verified standard Responses pricing. No catalog estimate grants admission.
//! Sources checked 2026-12-01: the Standard pricing table, model pages and caching guide.
//! https://developers.openai.com/api/docs/pricing
//! https://developers.openai.com/api/docs/models/gpt-5.6-sol
//! https://developers.openai.com/api/docs/models/gpt-5.4-mini
//! https://developers.openai.com/api/docs/models/gpt-4o
//! https://developers.openai.com/api/docs/guides/prompt-caching
//! https://developers.openai.com/api/reference/ruby/resources/responses/methods/create
//! GPT-5.6 Sol uses explicit-only caching with zero breakpoints: no cache writes,
//! no assumed cache hits. Its >272K tier applies to the full request.
//!
//! Each row is good until its expiry date (UTC, `yyyymmdd`, exclusive). To
//! refresh: re-read the pages above, correct the prices, and move the date.
//! Release preflight runs `every_tariff_outlives_a_release_built_today`, so
//! a build cannot ship a row about to lapse.
use serde_json::{json, Value};
#[derive(Clone, Copy, Debug)]
pub(super) struct Tariff {
    pub base_input: i64,
    pub base_output: i64,
    context: u64,
    output: u32,
    sol: bool,
}
/// Models, input and output price (micro-USD per 1M tokens / 1000), context
/// window, output cap, the Sol long-context tier, and the expiry date.
type Row = (&'static [&'static str], i64, i64, u64, u32, bool, u32);
const VERIFIED_FROM_UTC: u32 = 20261201;
const TARIFFS: &[Row] = &[
    (
        &["gpt-4o", "gpt-4o-2024-08-06", "gpt-4o-2024-11-20"],
        2500,
        10000,
        128000,
        16384,
        false,
        20261231,
    ),
    (
        &["gpt-5.4-mini", "gpt-5.4-mini-2026-03-17"],
        750,
        4500,
        400000,
        128000,
        false,
        20261231,
    ),
    // Standard rates after the November promotion; reserve at uncached rates.
    (
        &["gpt-5.6-sol"],
        5000,
        30000,
        1050000,
        128000,
        true,
        20261231,
    ),
];

pub(super) fn verified(model: &str, today_utc: u32) -> Result<Tariff, &'static str> {
    let Some(&(_, input, output, context, cap, sol, expires)) =
        TARIFFS.iter().find(|row| row.0.contains(&model))
    else {
        return Err(
            "The selected model has no verified strict spending tariff; no request was sent.",
        );
    };
    if today_utc < VERIFIED_FROM_UTC || today_utc >= expires {
        return Err("Verified product pricing needs refresh before another budgeted request.");
    }
    Ok(Tariff {
        base_input: input,
        base_output: output,
        context,
        output: cap,
        sol,
    })
}
/// The higher Standard tier prices the entire direct Sol request.
pub(crate) fn sol_is_long_context(input: u64) -> bool {
    input > 272_000
}

impl Tariff {
    pub fn rates(self, input: u64) -> (i64, i64) {
        if self.sol && sol_is_long_context(input) {
            (self.base_input * 2, self.base_output * 3 / 2)
        } else {
            (self.base_input, self.base_output)
        }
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
        if self.sol {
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
        verified("gpt-5.6-sol", VERIFIED_FROM_UTC).unwrap()
    }
    fn body() -> Value {
        json!({"model":"gpt-5.6-sol","input":[{"role":"user","content":[{"type":"input_text","text":"synthetic"}]}],"max_output_tokens":128000})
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
    fn conservative_expiry() {
        for model in ["gpt-5.6-sol", "gpt-4o", "gpt-5.4-mini"] {
            assert!(verified(model, 20261130).is_err(), "{model}");
            assert!(verified(model, 20261201).is_ok(), "{model}");
            assert!(verified(model, 20261230).is_ok(), "{model}");
            assert!(verified(model, 20261231).is_err(), "{model}");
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
        let lapsing: Vec<_> = TARIFFS
            .iter()
            .filter(|row| row.6 <= through)
            .map(|row| format!("{} (expires {})", row.0[0], row.6))
            .collect();
        assert!(
            lapsing.is_empty(),
            "these verified tariffs lapse within {RELEASE_WINDOW_DAYS} days of this build; \
             re-read the pricing pages named at the top of spending_tariff.rs and refresh \
             them: {lapsing:?}"
        );
    }
    #[test]
    fn no_alias_or_pro_inference() {
        for m in [
            "gpt-5.6",
            "gpt-5.6-sol-pro",
            "gpt-5.6-sol-unknown",
            "kimi-k2.6",
        ] {
            assert!(verified(m, VERIFIED_FROM_UTC).is_err());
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
    fn earlier_rates_preserved() {
        let t = verified("gpt-4o", VERIFIED_FROM_UTC).unwrap();
        assert_eq!(t.rates(100), (2500, 10000));
        let mut b = body();
        t.prepare(&mut b).unwrap();
        assert!(b.get("prompt_cache_options").is_none());
    }
}
