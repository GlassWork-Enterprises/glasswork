use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tauri::State;

use crate::llm::key_check::{self, KeyCheck, KEY_CHECK_TIMEOUT};
use crate::llm::{LlmManager, ModelTarget};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderCatalogEntry {
    pub id: String,
    pub name: String,
    pub requires_api_key: bool,
    pub default_model: String,
    pub source: String,
}

#[tauri::command]
pub async fn llm_provider_catalog() -> Result<Vec<ProviderCatalogEntry>, String> {
    Ok(provider_catalog())
}

fn provider_catalog() -> Vec<ProviderCatalogEntry> {
    let mut entries = crate::llm::providers::all_openai_compatible_configs()
        .into_iter()
        .map(|config| ProviderCatalogEntry {
            default_model: provider_default_model(
                &config.id,
                config.default_models.first().map(|model| model.id.as_str()),
            ),
            id: config.id,
            name: config.name,
            requires_api_key: config.requires_api_key,
            source: "rust_provider_config".to_string(),
        })
        .collect::<Vec<_>>();

    // The two custom adapters take their defaults from the same table as
    // everyone else; the first-run screen tests and saves exactly this model.
    entries.push(ProviderCatalogEntry {
        id: "anthropic".to_string(),
        name: "Anthropic".to_string(),
        requires_api_key: true,
        default_model: provider_default_model("anthropic", None),
        source: "custom_adapter".to_string(),
    });
    entries.push(ProviderCatalogEntry {
        id: "ollama".to_string(),
        name: "Ollama".to_string(),
        requires_api_key: false,
        default_model: provider_default_model("ollama", None),
        source: "custom_adapter".to_string(),
    });

    // Its models come from the person's plan, so it has no default here.
    entries.push(ProviderCatalogEntry {
        id: crate::chatgpt::PROVIDER_ID.to_string(),
        name: crate::chatgpt::PROVIDER_NAME.to_string(),
        requires_api_key: false,
        default_model: String::new(),
        source: "chatgpt_sign_in".to_string(),
    });

    entries.sort_by(|left, right| left.id.cmp(&right.id));
    entries.dedup_by(|left, right| left.id == right.id);
    entries
}

fn provider_default_model(provider_id: &str, first_model: Option<&str>) -> String {
    match provider_id {
        "glasswork_pro" | "glasswork_cloud" => "glassrouter/auto".to_string(),
        "zai" => "glm-5.2".to_string(),
        "openrouter" => "anthropic/claude-opus-5".to_string(),
        "google" => "gemini-3.7-flash".to_string(),
        // gpt-5.5 stays the default even though the 5.6 family is back in
        // the picker (served over /v1/responses by llm::openai_responses
        // since 2026-08-21 — chat-completions still rejects tools +
        // reasoning for 5.6, verified live 2026-08-20). Promote a 5.6
        // model here only after a live-key agent smoke on the new surface.
        "openai" => "gpt-5.5".to_string(),
        "xai" => "grok-4.5".to_string(),
        "meta" => "muse-spark-1.1".to_string(),
        "kimi" => "kimi-k2.7-code".to_string(),
        "qwen" => "qwen3.8-max".to_string(),
        "nvidia" => "nvidia/nemotron-3-super-120b-a12b".to_string(),
        "anthropic" => "claude-opus-5".to_string(),
        "ollama" => "llama3.1".to_string(),
        _ => first_model.unwrap_or("").to_string(),
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmCheckApiKeyRequest {
    pub provider_type: String,
    pub model: String,
    pub api_key: String,
}

/// The first-run screen's "Test and save": one short request with a pasted
/// key, before the frontend stores it with `set_api_key`. Only providers
/// that take a user key qualify; GlassWork's managed routing and Ollama
/// have no key to check.
#[tauri::command]
pub async fn llm_check_api_key(
    request: LlmCheckApiKeyRequest,
    llm_manager: State<'_, Arc<Mutex<LlmManager>>>,
) -> Result<KeyCheck, String> {
    let provider = request.provider_type.trim();
    let model = request.model.trim();
    let api_key = request.api_key.trim();
    let takes_a_key = provider_catalog().iter().any(|entry| {
        entry.id == provider
            && entry.requires_api_key
            && !crate::llm::is_managed_provider(&entry.id)
    });
    if !takes_a_key {
        return Err(format!("{provider} does not take a provider API key."));
    }
    if model.is_empty() {
        return Err("Choose a model to test the key with.".to_string());
    }
    if api_key.is_empty() {
        return Err("Paste an API key first.".to_string());
    }
    let manager = llm_manager.lock().clone_for_run();
    Ok(key_check::check_api_key(
        &manager,
        ModelTarget::new(provider, model, Some(api_key), None),
        KEY_CHECK_TIMEOUT,
    )
    .await)
}

/// Best-effort vision-capability lookup for the composer's image warning.
/// `Some(false)` only when a static catalog (provider defaults in
/// llm/providers.rs or the bundled local-model catalog) explicitly marks
/// the model text-only; `None` for unknown ids so callers never warn on
/// absence. Same authority the LLM layer uses to strip images before send.
#[tauri::command]
pub async fn llm_known_supports_vision(
    provider_type: String,
    model: String,
) -> Result<Option<bool>, String> {
    Ok(
        crate::llm::providers::known_supports_vision(&provider_type, &model)
            .or_else(|| super::local_models::local_catalog_supports_vision(&provider_type, &model)),
    )
}

#[tauri::command]
pub async fn llm_model_context_length(
    provider_type: String,
    model: String,
    base_url: Option<String>,
    llm_manager: State<'_, Arc<Mutex<LlmManager>>>,
) -> Result<Option<u32>, String> {
    let manager = llm_manager.lock().clone();
    manager
        .model_context_length(&provider_type, &model, base_url.as_deref())
        .await
        .map_err(|error| format!("Could not read model context length: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first-run screen tests and saves the catalog's default model, so
    /// every provider that takes a user key must name one, and the custom
    /// adapters must agree with the shared default table.
    #[test]
    fn every_key_provider_names_the_default_model_it_will_be_tested_with() {
        let catalog = provider_catalog();
        for entry in catalog
            .iter()
            .filter(|entry| entry.requires_api_key && !crate::llm::is_managed_provider(&entry.id))
        {
            assert!(
                !entry.default_model.trim().is_empty(),
                "{} has no default",
                entry.id
            );
        }
        for id in ["anthropic", "ollama"] {
            let entry = catalog.iter().find(|entry| entry.id == id).unwrap();
            assert_eq!(entry.default_model, provider_default_model(id, None));
        }
    }
}
