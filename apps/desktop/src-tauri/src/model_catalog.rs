//! Typed access to GlassRouter's generated offline model catalog.
//!
//! GlassRouter owns the schema and data. This module hides JSON parsing and
//! binding resolution so the rest of the desktop asks small domain questions
//! instead of maintaining provider/model tables of its own.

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
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Channel {
    Managed,
    Byok,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pricing {
    input_usd_per_million_tokens: f64,
    output_usd_per_million_tokens: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModelFacts {
    pub canonical_id: String,
    pub display_name: String,
    pub family: String,
    pub context_window_tokens: u32,
    pub max_output_tokens: Option<u32>,
    pub supports_tools: bool,
    pub supports_vision: bool,
    pub input_cost_per_million_tokens: Option<f64>,
    pub output_cost_per_million_tokens: Option<f64>,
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

fn provider_id(provider_type: &str) -> &str {
    catalog()
        .catalog_providers
        .iter()
        .find(|provider| {
            provider.id == provider_type
                || provider
                    .client_aliases
                    .iter()
                    .any(|alias| alias == provider_type)
        })
        .map_or(provider_type, |provider| provider.id.as_str())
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
            display_name: route.display_name.clone(),
            family: "route".to_string(),
            context_window_tokens: route.context_window_tokens,
            max_output_tokens: None,
            supports_tools: true,
            supports_vision: false,
            input_cost_per_million_tokens: None,
            output_cost_per_million_tokens: None,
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
    let pricing = binding.pricing.as_ref();
    ModelFacts {
        canonical_id: model.id.clone(),
        display_name: model.display_name.clone(),
        family: model.family.clone(),
        context_window_tokens: binding.context_window_tokens,
        max_output_tokens: model.max_output_tokens,
        supports_tools: binding.supports_tools,
        supports_vision: binding.supports_vision,
        input_cost_per_million_tokens: pricing.map(|value| value.input_usd_per_million_tokens),
        output_cost_per_million_tokens: pricing.map(|value| value.output_usd_per_million_tokens),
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

    #[test]
    fn unknown_pairs_are_not_guessed() {
        assert!(model_facts("openai", "future-model").is_none());
    }
}
