//! Typed access to GlassRouter's generated offline model catalog.
//!
//! GlassRouter owns the schema and data. This module hides JSON parsing and
//! binding resolution so the rest of the desktop asks small domain questions
//! instead of maintaining provider/model tables of its own. Nothing outside
//! it may infer a fact from a model's name (MODEL NAME LOCK,
//! `tests/contract_locks.rs`): what the desktop needs to know, the catalog
//! says, and an unlisted model gets the provider's plain defaults.

use std::sync::OnceLock;

use serde::Deserialize;

use crate::llm::ModelInfo;

const CATALOG_JSON: &str = include_str!("../../src/catalog/model-catalog.v1.json");

#[derive(Debug, Deserialize)]
struct Catalog {
    schema_version: u32,
    catalog_providers: Vec<Provider>,
    routes: Vec<Route>,
    models: Vec<Model>,
}

#[derive(Debug, Deserialize)]
struct Provider {
    id: String,
    #[serde(default)]
    client_aliases: Vec<String>,
    #[serde(default)]
    default_model_id: Option<String>,
    #[serde(default)]
    summarizer_model_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Route {
    id: String,
    display_name: String,
    context_window_tokens: u32,
    #[serde(default)]
    aliases: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct Model {
    id: String,
    display_name: String,
    family: String,
    #[serde(default)]
    aliases: Vec<String>,
    /// The provider's output-token limit for one response, when published.
    #[serde(default)]
    max_output_tokens: Option<u32>,
    bindings: Vec<Binding>,
}

#[derive(Debug, Deserialize)]
struct Binding {
    channel: Channel,
    provider_id: String,
    model_id: String,
    #[serde(default = "yes")]
    selectable: bool,
    context_window_tokens: u32,
    #[serde(default)]
    supports_tools: bool,
    #[serde(default)]
    supports_vision: bool,
    #[serde(default)]
    supports_embeddings: bool,
    #[serde(default)]
    pricing: Option<Pricing>,
    #[serde(default)]
    api_surface: Option<ApiSurface>,
    #[serde(default)]
    reasoning_effort: Option<ReasoningEffort>,
    #[serde(default)]
    reasoning_efforts: Option<ReasoningEfforts>,
    #[serde(default)]
    tool_schema_format: Option<ToolSchemaDialect>,
    #[serde(default)]
    fallback_model_ids: Vec<String>,
    #[serde(default)]
    strict_pricing: Option<StrictPricing>,
}

// The enums below are closed on purpose: a catalog that asks for something
// this build cannot do fails its tests instead of being ignored.

/// The wire API a model needs when it is not its provider's usual one.
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum ApiSurface {
    OpenaiResponses,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ReasoningEffort {
    /// The provider's `none`: the model answers without reasoning first.
    #[serde(rename = "none")]
    Off,
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

impl ReasoningEffort {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "none",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Xhigh => "xhigh",
            Self::Max => "max",
        }
    }

    /// The level a saved setting names, or `None` for a word this build
    /// does not know.
    pub fn parse(value: &str) -> Option<Self> {
        serde_json::from_value(serde_json::Value::String(value.to_string())).ok()
    }

    /// The two levels at which a model may reason for many minutes and spend
    /// far more output tokens than usual.
    fn is_extended(self) -> bool {
        matches!(self, Self::Xhigh | Self::Max)
    }

    /// How many times the usual quiet wait and turn limit a request at this
    /// level is allowed: a model may reason in silence for that long.
    pub fn wait_multiplier(effort: Option<Self>) -> u32 {
        match effort {
            Some(level) if level.is_extended() => 6,
            Some(Self::High) => 2,
            _ => 1,
        }
    }

    /// Reasoning is billed and capped as output, so the two highest levels
    /// need more room before the answer starts.
    pub fn output_allowance(effort: Option<Self>, usual: u32) -> u32 {
        if effort.is_some_and(Self::is_extended) {
            usual * 2
        } else {
            usual
        }
    }
}

/// The levels one provider accepts for one model.
#[derive(Debug, Deserialize)]
struct ReasoningEfforts {
    supported: Vec<ReasoningEffort>,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ToolSchemaDialect {
    Moonshot,
}

/// A price GlassRouter verified for hard spending limits. It restates the
/// rates so an edited price that nobody re-verified is refused.
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct StrictPricing {
    pub input_usd_per_million_tokens: f64,
    pub output_usd_per_million_tokens: f64,
    /// UTC `YYYY-MM-DD`; the start is inclusive, the end exclusive.
    pub verified_from: String,
    pub verified_until: String,
    /// None verifies a flat tariff. Tiered prices must independently agree.
    pub long_context: Option<LongContextPricing>,
    /// The price holds only while the request opts out of cache writes.
    pub explicit_cache_only: bool,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Channel {
    Managed,
    Byok,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Pricing {
    pub input_usd_per_million_tokens: f64,
    pub output_usd_per_million_tokens: f64,
    #[serde(default)]
    pub long_context: Option<LongContextPricing>,
    /// Share of the input rate a cached token bills at; absent means full.
    #[serde(default)]
    pub cache_read_multiplier: Option<f64>,
    #[serde(default)]
    pub cache_write_multiplier: Option<f64>,
}

/// Rates for the whole request once its prompt exceeds the threshold.
#[derive(Debug, Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LongContextPricing {
    pub threshold_tokens: u64,
    pub input_usd_per_million_tokens: f64,
    pub output_usd_per_million_tokens: f64,
}

impl Pricing {
    /// (input, output) USD per million tokens for a prompt of this size.
    pub fn rates(&self, prompt_tokens: u64) -> (f64, f64) {
        match self.long_context {
            Some(long) if prompt_tokens > long.threshold_tokens => (
                long.input_usd_per_million_tokens,
                long.output_usd_per_million_tokens,
            ),
            _ => (
                self.input_usd_per_million_tokens,
                self.output_usd_per_million_tokens,
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModelFacts {
    pub canonical_id: String,
    /// The provider's own id for the model, or the route id.
    pub model_id: String,
    pub display_name: String,
    pub family: String,
    pub context_window_tokens: u32,
    pub max_output_tokens: Option<u32>,
    pub supports_tools: bool,
    pub supports_vision: bool,
    pub pricing: Option<Pricing>,
    pub api_surface: Option<ApiSurface>,
    /// `None`: the model takes no reasoning options.
    pub reasoning_effort: Option<ReasoningEffort>,
    pub tool_schema_format: Option<ToolSchemaDialect>,
    pub fallback_model_ids: Vec<String>,
    pub strict_pricing: Option<StrictPricing>,
}

fn yes() -> bool {
    true
}

fn catalog() -> &'static Catalog {
    static CATALOG: OnceLock<Catalog> = OnceLock::new();
    CATALOG.get_or_init(|| {
        let catalog: Catalog =
            serde_json::from_str(CATALOG_JSON).expect("bundled model catalog must be valid");
        assert_eq!(
            catalog.schema_version, 1,
            "unsupported bundled catalog schema"
        );
        catalog
    })
}

fn provider(provider_type: &str) -> Option<&'static Provider> {
    catalog().catalog_providers.iter().find(|provider| {
        provider.id == provider_type
            || provider
                .client_aliases
                .iter()
                .any(|alias| alias == provider_type)
    })
}

fn provider_id(provider_type: &str) -> &str {
    provider(provider_type).map_or(provider_type, |provider| provider.id.as_str())
}

/// The model a new key for this provider starts on.
pub fn default_model(provider_type: &str) -> Option<&'static str> {
    provider(provider_type)?.default_model_id.as_deref()
}

/// The provider's cheaper model for background summaries.
pub fn summarizer_model(provider_type: &str) -> Option<&'static str> {
    provider(provider_type)?.summarizer_model_id.as_deref()
}

/// The tool-schema dialect a model's validator needs. A provider or pairing
/// the catalog does not list (a custom endpoint) takes the answer the same
/// model id has elsewhere, because the validator travels with the model.
pub fn tool_schema_format(provider_type: &str, model_id: &str) -> Option<ToolSchemaDialect> {
    if let Some(facts) = model_facts(provider_type, model_id) {
        return facts.tool_schema_format;
    }
    catalog()
        .models
        .iter()
        .flat_map(|model| &model.bindings)
        .find(|binding| binding.model_id == model_id)?
        .tool_schema_format
}

fn binding_channel(provider_id: &str) -> Channel {
    if provider_id == "glassrouter" {
        Channel::Managed
    } else {
        Channel::Byok
    }
}

/// Resolve one exact provider/model pair, including client provider aliases.
pub fn model_facts(provider_type: &str, model_id: &str) -> Option<ModelFacts> {
    if let Some(route) = catalog()
        .routes
        .iter()
        .find(|route| route.id == model_id || route.aliases.iter().any(|alias| alias == model_id))
    {
        return Some(ModelFacts {
            canonical_id: route.id.clone(),
            model_id: route.id.clone(),
            display_name: route.display_name.clone(),
            family: "route".to_string(),
            context_window_tokens: route.context_window_tokens,
            max_output_tokens: None,
            supports_tools: true,
            supports_vision: false,
            pricing: None,
            api_surface: None,
            reasoning_effort: None,
            tool_schema_format: None,
            fallback_model_ids: Vec::new(),
            strict_pricing: None,
        });
    }

    let provider_id = provider_id(provider_type);
    let channel = binding_channel(provider_id);
    catalog().models.iter().find_map(|model| {
        let binding = model.bindings.iter().find(|binding| {
            binding.channel == channel
                && binding.provider_id == provider_id
                && (binding.model_id == model_id
                    || model.id == model_id
                    || model.aliases.iter().any(|alias| alias == model_id))
        })?;
        Some(facts(model, binding))
    })
}

/// The chosen level, if this exact provider/model pair accepts it. Anything
/// else is left out of the request, because a provider refuses a request
/// that names a level its model does not take.
pub fn accepted_effort(
    provider_type: &str,
    model_id: &str,
    chosen: Option<ReasoningEffort>,
) -> Option<ReasoningEffort> {
    let chosen = chosen?;
    let provider_id = provider_id(provider_type);
    let channel = binding_channel(provider_id);
    catalog()
        .models
        .iter()
        .flat_map(|model| &model.bindings)
        .find(|binding| {
            binding.channel == channel
                && binding.provider_id == provider_id
                && binding.model_id == model_id
        })?
        .reasoning_efforts
        .as_ref()?
        .supported
        .contains(&chosen)
        .then_some(chosen)
}

/// Selectable non-embedding models exposed by a provider's desktop adapter.
pub fn models_for_provider(provider_type: &str) -> Vec<ModelInfo> {
    let provider_id = provider_id(provider_type);
    let channel = binding_channel(provider_id);
    catalog()
        .models
        .iter()
        .flat_map(|model| {
            model
                .bindings
                .iter()
                .filter(move |binding| {
                    binding.channel == channel
                        && binding.provider_id == provider_id
                        && binding.selectable
                        && !binding.supports_embeddings
                })
                .map(|binding| ModelInfo {
                    id: binding.model_id.clone(),
                    name: model.display_name.clone(),
                    context_length: Some(binding.context_window_tokens),
                    supports_vision: binding.supports_vision,
                    supports_tools: binding.supports_tools,
                })
        })
        .collect()
}

/// OpenAI models with a price verified for hard spending limits, by exact id.
#[cfg(test)]
pub fn strictly_priced_openai_models() -> Vec<(String, StrictPricing)> {
    catalog()
        .models
        .iter()
        .flat_map(|model| &model.bindings)
        .filter(|binding| binding.channel == Channel::Byok && binding.provider_id == "openai")
        .filter_map(|binding| Some((binding.model_id.clone(), binding.strict_pricing.clone()?)))
        .collect()
}

/// Offline managed choices: the durable routes. The bundled snapshot
/// carries no `free_tier` block, and this module reads none.
pub fn managed_models() -> Vec<ModelInfo> {
    catalog()
        .routes
        .iter()
        .filter(|route| route.id != "glassrouter/embedding")
        .map(|route| ModelInfo {
            id: route.id.clone(),
            name: route.display_name.clone(),
            context_length: Some(route.context_window_tokens),
            supports_vision: false,
            supports_tools: true,
        })
        .collect()
}

fn facts(model: &Model, binding: &Binding) -> ModelFacts {
    ModelFacts {
        canonical_id: model.id.clone(),
        model_id: binding.model_id.clone(),
        display_name: model.display_name.clone(),
        family: model.family.clone(),
        context_window_tokens: binding.context_window_tokens,
        max_output_tokens: model.max_output_tokens,
        supports_tools: binding.supports_tools,
        supports_vision: binding.supports_vision,
        pricing: binding.pricing,
        api_surface: binding.api_surface,
        reasoning_effort: binding.reasoning_effort,
        tool_schema_format: binding.tool_schema_format,
        fallback_model_ids: binding.fallback_model_ids.clone(),
        strict_pricing: binding.strict_pricing.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_provider_aliases_and_binding_specific_capabilities() {
        let kimi = model_facts("kimi", "kimi-k3").unwrap();
        assert_eq!(kimi.canonical_id, "kimi-k3");
        assert_eq!(kimi.context_window_tokens, 1_048_576);

        let managed = model_facts("glasswork_pro", "glm-5.2").unwrap();
        let byok = model_facts("zai", "glm-5.2").unwrap();
        assert!(!managed.supports_tools);
        assert!(byok.supports_tools);
    }

    #[test]
    fn an_effort_level_is_kept_only_where_the_provider_takes_it() {
        use ReasoningEffort::{High, Max, Minimal};
        let max = accepted_effort("anthropic", "claude-opus-5-6", Some(Max));
        assert_eq!(max, Some(Max));
        assert_eq!(
            accepted_effort("anthropic", "claude-opus-5-6", Some(Minimal)),
            None
        );
        assert_eq!(accepted_effort("anthropic", "claude-opus-5-6", None), None);
        // No levels listed, an unknown model, and a custom endpoint.
        assert_eq!(
            accepted_effort("anthropic", "claude-haiku-4-5", Some(High)),
            None
        );
        assert_eq!(accepted_effort("openai", "unlisted", Some(High)), None);
        assert_eq!(accepted_effort("custom", "gpt-5.6-sol", Some(High)), None);
    }

    #[test]
    fn effort_levels_read_and_write_the_providers_words() {
        for word in ["none", "minimal", "low", "medium", "high", "xhigh", "max"] {
            assert_eq!(ReasoningEffort::parse(word).unwrap().as_str(), word);
        }
        assert_eq!(ReasoningEffort::parse("ultra"), None);
    }

    #[test]
    fn lists_provider_and_managed_models_from_catalog() {
        assert!(models_for_provider("openrouter")
            .iter()
            .any(|model| model.id == "openai/gpt-5.6-sol"));
        assert!(managed_models()
            .iter()
            .any(|model| model.id == "glassrouter/auto"));
        assert!(managed_models()
            .iter()
            .all(|model| model.id.starts_with("glassrouter/")));
    }

    /// Every model the catalog tells the desktop to call resolves on the
    /// provider that names it.
    #[test]
    fn instructions_name_models_the_same_provider_serves() {
        let mut defaults = 0;
        for provider in &catalog().catalog_providers {
            for model in [&provider.default_model_id, &provider.summarizer_model_id]
                .into_iter()
                .flatten()
            {
                defaults += 1;
                assert!(
                    model_facts(&provider.id, model).is_some(),
                    "{}: {model}",
                    provider.id
                );
            }
        }
        assert!(defaults > 10, "catalog defaults collapsed to {defaults}");
        for binding in catalog().models.iter().flat_map(|model| &model.bindings) {
            for fallback in &binding.fallback_model_ids {
                assert!(
                    model_facts(&binding.provider_id, fallback).is_some(),
                    "{}: {fallback}",
                    binding.model_id
                );
            }
        }
    }

    #[test]
    fn unknown_pairs_are_not_guessed() {
        assert!(model_facts("openai", "future-model").is_none());
    }
}
