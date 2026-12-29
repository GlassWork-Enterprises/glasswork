use super::openai_compat::{ProviderConfig, ReasoningReplay};
use super::tool_schema::ToolSchemaFormat;

fn provider_config(id: &str, name: &str, default_base_url: &str) -> ProviderConfig {
    ProviderConfig {
        id: id.to_string(),
        name: name.to_string(),
        default_base_url: default_base_url.to_string(),
        auth_header: "Authorization".to_string(),
        auth_prefix: "Bearer ".to_string(),
        default_models: crate::model_catalog::models_for_provider(id),
        extra_headers: vec![],
        requires_api_key: true,
        tool_schema_format: ToolSchemaFormat::Native,
        reasoning_replay: ReasoningReplay::None,
    }
}

pub fn openai_config() -> ProviderConfig {
    provider_config("openai", "OpenAI", "https://api.openai.com/v1")
}

/// The person's ChatGPT plan. Not in [`all_openai_compatible_configs`]: it
/// signs in instead of taking a key, and only
/// `openai_responses::chatgpt_plan` may send its requests.
pub(crate) fn chatgpt_config() -> ProviderConfig {
    let mut config = provider_config(
        crate::chatgpt::PROVIDER_ID,
        crate::chatgpt::PROVIDER_NAME,
        crate::chatgpt::wire::API_BASE,
    );
    config.requires_api_key = false;
    config
}

pub fn google_config() -> ProviderConfig {
    provider_config(
        "google",
        "Google AI",
        "https://generativelanguage.googleapis.com/v1beta/openai",
    )
}

pub fn groq_config() -> ProviderConfig {
    provider_config("groq", "GroqCloud", "https://api.groq.com/openai/v1")
}

pub fn xai_config() -> ProviderConfig {
    provider_config("xai", "xAI", "https://api.x.ai/v1")
}

pub fn meta_config() -> ProviderConfig {
    provider_config("meta", "Llama / Meta Model API", "https://api.meta.ai/v1")
}

pub fn deepseek_config() -> ProviderConfig {
    provider_config("deepseek", "DeepSeek", "https://api.deepseek.com")
}

pub fn mistral_config() -> ProviderConfig {
    provider_config("mistral", "Mistral AI", "https://api.mistral.ai/v1")
}

pub fn nvidia_config() -> ProviderConfig {
    provider_config("nvidia", "NVIDIA", "https://integrate.api.nvidia.com/v1")
}

pub fn kimi_config() -> ProviderConfig {
    // Moonshot international and China keys are not interchangeable. China
    // users can override this default base URL.
    let mut config = provider_config("kimi", "Kimi (Moonshot)", "https://api.moonshot.ai/v1");
    config.tool_schema_format = ToolSchemaFormat::Moonshot;
    config.reasoning_replay = ReasoningReplay::AllTurns;
    config
}

pub fn qwen_config() -> ProviderConfig {
    // Model ids in the catalog target this US endpoint; some carry `-us`.
    provider_config(
        "qwen",
        "Qwen (Alibaba)",
        "https://dashscope-us.aliyuncs.com/compatible-mode/v1",
    )
}

pub fn zai_config() -> ProviderConfig {
    let mut config = provider_config("zai", "Z.ai", "https://api.z.ai/api/paas/v4");
    config.reasoning_replay = ReasoningReplay::CurrentTurn;
    config
}

pub fn openrouter_config() -> ProviderConfig {
    let mut config = provider_config("openrouter", "OpenRouter", "https://openrouter.ai/api/v1");
    config.extra_headers = vec![
        (
            "HTTP-Referer".to_string(),
            "https://glasswork.app".to_string(),
        ),
        ("X-Title".to_string(), "GlassWork".to_string()),
    ];
    config
}

/// The managed provider: GlassRouter routing that a GlassWork account token
/// pays for. This build ships no accounts, so it never has that token
/// (`commands::cloud::ACCOUNT_SERVICE_ENABLED`). The generated snapshot
/// supplies offline choices.
pub fn glasswork_pro_config() -> ProviderConfig {
    let mut config = provider_config(
        "glasswork_pro",
        "GlassRouter",
        "https://api.glasswork.app/v1",
    );
    config.default_models = crate::model_catalog::managed_models();
    config.extra_headers = vec![("X-GlassWork-Client".to_string(), "desktop".to_string())];
    config
}

/// Legacy alias for stored settings. New UI should write `glasswork_pro`.
pub fn glasswork_cloud_config() -> ProviderConfig {
    let mut config = glasswork_pro_config();
    config.id = "glasswork_cloud".to_string();
    config.name = "GlassRouter (legacy)".to_string();
    config
}

/// The tool-schema dialect for one request. Moonshot's validator rejects raw
/// `oneOf` whichever route reaches it, so a Kimi model selects the lowering
/// through a gateway too (OpenRouter `moonshotai/kimi-k3`, GlassRouter
/// `kimi-k3`). The lowering preserves the schema's meaning, so a host that
/// serves Kimi without that validator loses nothing.
pub(super) fn tool_schema_format(config: &ProviderConfig, model: &str) -> ToolSchemaFormat {
    if is_kimi_model(model) {
        ToolSchemaFormat::Moonshot
    } else {
        config.tool_schema_format
    }
}

/// Kimi model ids, bare or gateway-qualified: `kimi-k3`, `moonshotai/kimi-k3`,
/// `kimi/kimi-k2.7-code-highspeed`.
fn is_kimi_model(model: &str) -> bool {
    model
        .rsplit('/')
        .next()
        .is_some_and(|name| name.to_ascii_lowercase().starts_with("kimi-"))
}

/// Binding-specific vision capability, or `None` for unknown/custom models.
pub fn known_supports_vision(provider_type: &str, model: &str) -> Option<bool> {
    crate::model_catalog::model_facts(crate::chatgpt::catalog_provider(provider_type), model)
        .map(|facts| facts.supports_vision)
}

/// All OpenAI-compatible providers (Anthropic and Ollama use custom adapters).
pub fn all_openai_compatible_configs() -> Vec<ProviderConfig> {
    vec![
        openai_config(),
        google_config(),
        groq_config(),
        xai_config(),
        meta_config(),
        deepseek_config(),
        mistral_config(),
        nvidia_config(),
        kimi_config(),
        qwen_config(),
        zai_config(),
        openrouter_config(),
        glasswork_pro_config(),
        glasswork_cloud_config(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every catalog model of the Kimi family, on every compatible route,
    /// gets the Moonshot dialect; every other model keeps its provider's.
    #[test]
    fn schema_dialect_follows_the_catalog_kimi_family_on_every_route() {
        let mut gateway_kimi_models = 0;
        for config in all_openai_compatible_configs() {
            for model in &config.default_models {
                let kimi = crate::model_catalog::model_facts(&config.id, &model.id)
                    .is_some_and(|facts| facts.family == "kimi");
                gateway_kimi_models += usize::from(kimi && config.id != "kimi");
                let expected =
                    kimi || matches!(config.tool_schema_format, ToolSchemaFormat::Moonshot);
                assert_eq!(
                    matches!(
                        tool_schema_format(&config, &model.id),
                        ToolSchemaFormat::Moonshot
                    ),
                    expected,
                    "{}/{}",
                    config.id,
                    model.id
                );
            }
        }
        assert!(gateway_kimi_models >= 1, "no gateway Kimi model exercised");
        // The managed route lists only its durable routes offline, so its
        // Kimi binding is checked by name.
        assert!(
            crate::model_catalog::model_facts("glasswork_pro", "kimi-k3")
                .is_some_and(|facts| facts.family == "kimi")
        );
        assert!(matches!(
            tool_schema_format(&glasswork_pro_config(), "kimi-k3"),
            ToolSchemaFormat::Moonshot
        ));
    }
}
