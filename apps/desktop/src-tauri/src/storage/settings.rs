use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use tauri::AppHandle;

use super::db;

const SETTINGS_KEY: &str = "app_settings";

/// Its own row: the page saves `AppSettings` whole, from the copy it read at
/// launch, and would put back an answer given since.
const KEEP_WORKING_AGREED_KEY: &str = "keep_working_agreed";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    pub theme: Theme,
    #[serde(default = "default_provider_settings")]
    pub default_provider: Option<ProviderSettings>,
    pub terminal: TerminalSettings,
    pub editor: EditorSettings,
    pub comms: CommsSettings,
    #[serde(default)]
    pub updates: UpdateSettings,
    #[serde(default)]
    pub agent: AgentSettings,
    #[serde(default)]
    pub grounded_research: GroundedResearchSettings,
    /// Project-independent Chat preferences. Kept separate from the app-wide
    /// default so changing models in the popup does not affect Workroom.
    #[serde(default)]
    pub chat: ChatSettings,
    /// Renamed from `knowledge`; the alias keeps previously saved settings
    /// files deserializing. The next save writes the new `gr` key.
    #[serde(default, alias = "knowledge")]
    pub gr: GrSettings,
    /// Account sign-in state. Values stay `local`/`cloud` for settings-file
    /// compatibility, but the UI presents this as signed in or signed out.
    #[serde(default)]
    pub account_mode: AccountMode,
    /// Override for the GlassWork account-service API base URL. Used during development
    /// to point at `http://localhost:3000/v1`; unset in production targets
    /// `https://api.glasswork.app/v1`.
    #[serde(default)]
    pub cloud_api_base: Option<String>,
    /// Per-extension toggles. Runtime manifests in `extensions/*` decide
    /// whether a toggle is currently actionable. Default: every flag is false.
    #[serde(default)]
    pub extensions: ExtensionToggles,
    /// Closing the window hides it while work goes on (`keep_working.rs`,
    /// macOS 14.6 and later). OFF quits, as GlassWork did before.
    #[serde(default = "default_true")]
    pub keep_working_when_closed: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme: Theme::default(),
            default_provider: default_provider_settings(),
            terminal: TerminalSettings::default(),
            editor: EditorSettings::default(),
            comms: CommsSettings::default(),
            updates: UpdateSettings::default(),
            agent: AgentSettings::default(),
            grounded_research: GroundedResearchSettings::default(),
            chat: ChatSettings::default(),
            gr: GrSettings::default(),
            account_mode: AccountMode::default(),
            cloud_api_base: None,
            extensions: ExtensionToggles::default(),
            keep_working_when_closed: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ChatSettings {
    #[serde(default)]
    pub default_provider: Option<ProviderSettings>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroundedResearchSettings {
    #[serde(default)]
    pub default_provider: Option<ProviderSettings>,
    pub auto_import_prompt_urls: bool,
}

impl Default for GroundedResearchSettings {
    fn default() -> Self {
        Self {
            default_provider: None,
            auto_import_prompt_urls: true,
        }
    }
}

/// The default (a fresh install's) indexes on-device.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrSettings {
    /// Legacy gate for the cloud embedding chain, read only when no
    /// `embedding_model` is selected. ON sends chunk text to OpenAI with the
    /// user's own key; OFF (default since 2026-10-25) keeps indexing
    /// on-device with the hash embedder, so only a user who picks the OpenAI
    /// embedder sends source text to OpenAI. Settings shows no toggle: the
    /// Grounded Research model picker writes it from the embedder the user
    /// picks.
    #[serde(default)]
    pub cloud_embeddings: bool,
    /// Selected retrieval embedder. None preserves older settings files:
    /// `cloud_embeddings=true` means OpenAI cloud semantic embeddings;
    /// `cloud_embeddings=false` means local hash fallback.
    #[serde(default)]
    pub embedding_model: Option<String>,
}

fn default_true() -> bool {
    true
}

/// User overrides for extension enablement.
///
/// Keys are manifest-defined (`settingsKey` when present, otherwise the
/// extension id). This keeps the core from needing a Rust field every time a
/// bundled extension moves in or out of the default install set.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionToggles {
    #[serde(flatten)]
    pub values: BTreeMap<String, bool>,
}

impl ExtensionToggles {
    pub fn get(&self, key: &str) -> Option<bool> {
        self.values.get(key).copied()
    }

    pub fn set(&mut self, key: impl Into<String>, enabled: bool) {
        self.values.insert(key.into(), enabled);
    }
}

fn default_provider_settings() -> Option<ProviderSettings> {
    // The managed GlassRouter auto route. This build ships no accounts, so
    // nothing runs on it (`commands::cloud::ACCOUNT_SERVICE_ENABLED`): a new
    // install asks the user to connect a model instead of starting on one
    // they did not pick. Never default to a local model.
    Some(ProviderSettings {
        provider_type: "glasswork_pro".to_string(),
        model: "glassrouter/auto".to_string(),
        base_url: None,
    })
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum AccountMode {
    #[default]
    Local,
    Cloud,
}

/// User-configurable agent settings. `auto_rubber_duck` is retained for older
/// settings payloads; review hooks now live behind the extension protocol.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSettings {
    pub auto_rubber_duck: bool,
    /// Allowance for each new conversation; followups share its durable
    /// balance. None leaves new conversations unbudgeted, without erasing
    /// an existing allowance or changing previously configured dollars.
    #[serde(default)]
    pub max_budget_usd: Option<f64>,
    /// User-extended Bash allowlist. Empty list ⇒ defaults from
    /// `agent::bash_allowlist::default_rules` apply. Non-empty ⇒
    /// these rules entirely replace the defaults.
    #[serde(default)]
    pub bash_allowlist: Vec<crate::agent::bash_allowlist::BashRule>,
    /// Context-window management for long agent runs: stale tool results
    /// are squashed mid-run, and the middle of the history is compacted
    /// into an LLM summary as the window nears its limit, with boundaries
    /// recorded to the context ledger (`agent/simple_loop_context.rs`).
    /// OFF keeps the full verbatim history until the provider rejects it.
    #[serde(default = "default_true")]
    pub context_compaction: bool,
    /// The Glass Box auto ↔ ask switch (master plan SL1). OFF (default):
    /// Workroom and Workbench runs launch in `auto` permission mode —
    /// bounded-tool approvals auto-allow (product decision, 2026-08-12),
    /// while every shell command and Python script still requires
    /// approval of that exact call, as do connector calls that may send
    /// or change something. Hard denials, the trust audit, and the
    /// workbook-scope prompt-injection guard stay live. ON: runs
    /// launch in default permission mode, where the per-tool
    /// `TrustPolicy` defaults govern (`security/trust.rs`) — ledger
    /// writes, connector calls, risky shell commands, and destructive
    /// tools ask first. The frontend composer switches read and write
    /// this field through `surfaceSessionStore.fullAccess`.
    #[serde(default)]
    pub ask_before_acting: bool,
    /// The effort level the user chose for a model, by `provider/model`. A
    /// model with no entry keeps its provider's default. Plain text, so a
    /// level from a newer build never makes the settings unreadable.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub reasoning_efforts: BTreeMap<String, String>,
}

impl AgentSettings {
    pub fn reasoning_effort(
        &self,
        provider_type: &str,
        model: &str,
    ) -> Option<crate::model_catalog::ReasoningEffort> {
        let level = self
            .reasoning_efforts
            .get(&format!("{provider_type}/{model}"))?;
        crate::model_catalog::ReasoningEffort::parse(level)
    }
}

impl Default for AgentSettings {
    fn default() -> Self {
        Self {
            auto_rubber_duck: false,
            max_budget_usd: None,
            bash_allowlist: Vec::new(),
            context_compaction: true,
            ask_before_acting: false,
            reasoning_efforts: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum Theme {
    #[default]
    Dark,
    Light,
    System,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSettings {
    pub provider_type: String,
    pub model: String,
    pub base_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalSettings {
    pub font_family: String,
    pub font_size: u32,
    pub cursor_blink: bool,
    pub scrollback: u32,
    #[serde(default)]
    pub default_directory_mode: TerminalDefaultDirectoryMode,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum TerminalDefaultDirectoryMode {
    #[default]
    Project,
    Home,
}

impl Default for TerminalSettings {
    fn default() -> Self {
        Self {
            font_family: "JetBrains Mono, Menlo, monospace".to_string(),
            font_size: 14,
            cursor_blink: true,
            scrollback: 10000,
            default_directory_mode: TerminalDefaultDirectoryMode::Project,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditorSettings {
    pub tab_size: u32,
    pub insert_spaces: bool,
    pub word_wrap: bool,
}

impl Default for EditorSettings {
    fn default() -> Self {
        Self {
            tab_size: 2,
            insert_spaces: true,
            word_wrap: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CommsSettings {
    pub auto_start_daemon: bool,
    pub daemon_port: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateSettings {
    pub auto_check: bool,
    pub download_in_background: bool,
    pub notify_on_available: bool,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self {
            auto_check: true,
            download_in_background: false,
            notify_on_available: true,
        }
    }
}

pub async fn get_settings(
    _app: &AppHandle,
) -> Result<AppSettings, Box<dyn std::error::Error + Send + Sync>> {
    db::with_db(load_settings)
}

fn load_settings(
    conn: &rusqlite::Connection,
) -> Result<AppSettings, Box<dyn std::error::Error + Send + Sync>> {
    let json: Option<String> = conn
        .query_row(
            "SELECT value_json FROM settings WHERE key = ?",
            [SETTINGS_KEY],
            |row| row.get(0),
        )
        .optional()?;
    let settings = match json {
        None => AppSettings::default(),
        Some(json) => serde_json::from_str(&json).map_err(|error| format!(
            "Saved settings could not be read and have been preserved: {error}. Restore compatible settings before saving changes."
        ))?,
    };
    Ok(normalize_settings(settings))
}

pub async fn save_settings(
    _app: &AppHandle,
    settings: &AppSettings,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    db::with_db(|conn| save_settings_to_connection(conn, settings))
}

/// Whether the user once answered Keep Working when closing the window.
/// Asked again when that cannot be read.
pub fn keep_working_agreed() -> bool {
    let agreed = db::with_db(|conn| {
        let saved: Option<String> = conn
            .query_row(
                "SELECT value_json FROM settings WHERE key = ?",
                [KEEP_WORKING_AGREED_KEY],
                |row| row.get(0),
            )
            .optional()?;
        Ok(saved.as_deref() == Some("true"))
    });
    agreed.unwrap_or_else(|error| {
        tracing::warn!("Could not read the answer about closing the window: {error}");
        false
    })
}

pub fn remember_keep_working_agreed() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    db::with_db(|conn| {
        conn.execute(
            "INSERT OR REPLACE INTO settings (key, value_json) VALUES (?, 'true')",
            [KEEP_WORKING_AGREED_KEY],
        )?;
        Ok(())
    })
}

fn save_settings_to_connection(
    conn: &rusqlite::Connection,
    settings: &AppSettings,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    // A frontend that retained defaults after a failed load must not replace
    // the unreadable user's record with those defaults on its next update.
    load_settings(conn)?;
    let normalized = normalize_settings(settings.clone());
    conn.execute(
        "INSERT OR REPLACE INTO settings (key, value_json) VALUES (?, ?)",
        rusqlite::params![SETTINGS_KEY, serde_json::to_string(&normalized)?,],
    )?;
    Ok(())
}

fn normalize_settings(mut settings: AppSettings) -> AppSettings {
    if let Some(provider) = settings.default_provider.as_mut() {
        if provider.provider_type == "glasswork_cloud" {
            provider.provider_type = "glasswork_pro".to_string();
        }
    }
    if let Some(provider) = settings.grounded_research.default_provider.as_mut() {
        if provider.provider_type == "glasswork_cloud" {
            provider.provider_type = "glasswork_pro".to_string();
        }
    }
    if settings
        .gr
        .embedding_model
        .as_deref()
        .is_some_and(|model| model.trim().is_empty())
    {
        settings.gr.embedding_model = None;
    }
    settings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_effort_level_is_read_for_its_own_model_only() {
        let mut saved = serde_json::to_value(AgentSettings::default()).unwrap();
        assert!(saved.get("reasoningEfforts").is_none());
        saved["reasoningEfforts"] =
            serde_json::json!({ "openai/one": "xhigh", "openai/two": "level-from-a-newer-build" });
        let settings: AgentSettings = serde_json::from_value(saved).unwrap();
        assert_eq!(
            settings.reasoning_effort("openai", "one"),
            Some(crate::model_catalog::ReasoningEffort::Xhigh)
        );
        assert_eq!(settings.reasoning_effort("openai", "two"), None);
        assert_eq!(settings.reasoning_effort("openrouter", "one"), None);
    }

    #[test]
    fn release_safety_unreadable_settings_survive_load_and_save_attempts() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE settings (key TEXT PRIMARY KEY, value_json TEXT NOT NULL)",
        )
        .unwrap();
        let mut incompatible = serde_json::to_value(AppSettings::default()).unwrap();
        incompatible["theme"] = serde_json::json!("future-theme");
        for original in ["{broken settings".to_string(), incompatible.to_string()] {
            conn.execute(
                "INSERT OR REPLACE INTO settings VALUES (?1, ?2)",
                rusqlite::params![SETTINGS_KEY, original],
            )
            .unwrap();
            assert!(load_settings(&conn)
                .unwrap_err()
                .to_string()
                .contains("preserved"));
            assert!(save_settings_to_connection(&conn, &AppSettings::default()).is_err());
            let stored: String = conn
                .query_row(
                    "SELECT value_json FROM settings WHERE key = ?1",
                    [SETTINGS_KEY],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(stored, original);
        }
    }

    #[test]
    fn release_safety_legacy_settings_retain_explicit_preferences() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE settings (key TEXT PRIMARY KEY, value_json TEXT NOT NULL)",
        )
        .unwrap();
        assert!(load_settings(&conn).is_ok(), "new installs use defaults");
        let mut legacy = serde_json::to_value(AppSettings::default()).unwrap();
        legacy.as_object_mut().unwrap().remove("chat");
        legacy["agent"]["askBeforeActing"] = serde_json::json!(true);
        legacy["editor"]["tabSize"] = serde_json::json!(8);
        conn.execute(
            "INSERT INTO settings VALUES (?1, ?2)",
            rusqlite::params![SETTINGS_KEY, legacy.to_string()],
        )
        .unwrap();
        let settings = load_settings(&conn).unwrap();
        save_settings_to_connection(&conn, &settings).unwrap();
        let saved = serde_json::to_value(load_settings(&conn).unwrap()).unwrap();
        assert_eq!(saved["agent"]["askBeforeActing"], true);
        assert_eq!(saved["editor"]["tabSize"], 8);
    }

    #[test]
    fn settings_without_chat_preferences_remain_compatible() {
        let mut value = serde_json::to_value(AppSettings::default()).expect("serialize settings");
        value
            .as_object_mut()
            .expect("settings object")
            .remove("chat");

        let settings: AppSettings =
            serde_json::from_value(value).expect("deserialize old settings");

        assert!(settings.chat.default_provider.is_none());
    }

    #[test]
    fn settings_saved_before_the_window_switch_turn_it_on_and_off_stays_off() {
        let mut value = serde_json::to_value(AppSettings::default()).unwrap();
        assert_eq!(value["keepWorkingWhenClosed"], true);
        value["keepWorkingWhenClosed"] = serde_json::json!(false);
        let off: AppSettings = serde_json::from_value(value.clone()).unwrap();
        assert!(!off.keep_working_when_closed);
        value
            .as_object_mut()
            .unwrap()
            .remove("keepWorkingWhenClosed");
        let older: AppSettings = serde_json::from_value(value).unwrap();
        assert!(older.keep_working_when_closed);
    }

    #[test]
    fn legacy_agent_permission_mode_is_ignored_and_dropped() {
        let mut value = serde_json::to_value(AppSettings::default()).expect("serialize settings");
        value["agent"]["permissionMode"] = serde_json::json!("bypass");

        let settings: AppSettings =
            serde_json::from_value(value).expect("legacy settings deserialize");
        let saved = serde_json::to_value(settings).expect("settings serialize");

        assert!(saved["agent"].get("permissionMode").is_none());
    }

    #[test]
    fn agent_settings_without_context_compaction_default_it_on() {
        let settings: AgentSettings = serde_json::from_value(serde_json::json!({
            "autoRubberDuck": false,
        }))
        .expect("old agent settings deserialize");

        assert!(settings.context_compaction);
        assert!(AppSettings::default().agent.context_compaction);
    }

    #[test]
    fn agent_settings_without_ask_before_acting_default_it_off() {
        let settings: AgentSettings = serde_json::from_value(serde_json::json!({
            "autoRubberDuck": false,
        }))
        .expect("old agent settings deserialize");

        assert!(!settings.ask_before_acting);
        assert!(!AppSettings::default().agent.ask_before_acting);

        let restored: AgentSettings = serde_json::from_value(
            serde_json::to_value(AgentSettings {
                ask_before_acting: true,
                ..AgentSettings::default()
            })
            .expect("agent settings serialize"),
        )
        .expect("agent settings deserialize");
        assert!(restored.ask_before_acting);
    }

    #[test]
    fn legacy_knowledge_key_deserializes_as_gr_settings() {
        let mut value = serde_json::to_value(AppSettings::default()).expect("serialize settings");
        let object = value.as_object_mut().expect("settings object");
        object.remove("gr");
        object.insert(
            "knowledge".to_string(),
            serde_json::json!({
                "cloudEmbeddings": false,
                "embeddingModel": "local-hash"
            }),
        );

        let settings: AppSettings =
            serde_json::from_value(value).expect("deserialize legacy knowledge settings");

        assert!(!settings.gr.cloud_embeddings);
        assert_eq!(settings.gr.embedding_model.as_deref(), Some("local-hash"));
    }

    /// Fresh installs and saved settings that never chose index on-device;
    /// a saved choice of the OpenAI embedder keeps it.
    #[test]
    fn gr_settings_index_on_device_unless_openai_was_saved() {
        assert!(!AppSettings::default().gr.cloud_embeddings);
        let unchosen: GrSettings = serde_json::from_value(serde_json::json!({})).unwrap();
        assert!(!unchosen.cloud_embeddings);
        let saved: GrSettings = serde_json::from_value(serde_json::json!({
            "cloudEmbeddings": true,
            "embeddingModel": "cloud:text-embedding-3-small"
        }))
        .unwrap();
        assert!(saved.cloud_embeddings);
        assert_eq!(
            saved.embedding_model.as_deref(),
            Some("cloud:text-embedding-3-small")
        );
    }

    #[test]
    fn chat_provider_round_trips_separately_from_the_app_default() {
        let mut settings = AppSettings::default();
        let app_default = settings.default_provider.clone();
        settings.chat.default_provider = Some(ProviderSettings {
            provider_type: "anthropic".to_string(),
            model: "claude-sonnet".to_string(),
            base_url: Some("https://example.test".to_string()),
        });

        let restored: AppSettings =
            serde_json::from_value(serde_json::to_value(settings).expect("serialize settings"))
                .expect("deserialize settings");

        assert_eq!(
            restored
                .chat
                .default_provider
                .as_ref()
                .map(|provider| provider.model.as_str()),
            Some("claude-sonnet")
        );
        assert_eq!(
            restored
                .default_provider
                .as_ref()
                .map(|provider| provider.model.as_str()),
            app_default.as_ref().map(|provider| provider.model.as_str())
        );
    }

    #[test]
    fn normalization_upgrades_legacy_provider_names_and_blank_embedding_model() {
        let mut settings = AppSettings::default();
        settings
            .default_provider
            .as_mut()
            .expect("default provider")
            .provider_type = "glasswork_cloud".to_string();
        settings.grounded_research.default_provider = Some(ProviderSettings {
            provider_type: "glasswork_cloud".to_string(),
            model: "research".to_string(),
            base_url: None,
        });
        settings.gr.embedding_model = Some("   ".to_string());

        let normalized = normalize_settings(settings);

        assert_eq!(
            normalized
                .default_provider
                .as_ref()
                .map(|provider| provider.provider_type.as_str()),
            Some("glasswork_pro")
        );
        assert_eq!(
            normalized
                .grounded_research
                .default_provider
                .as_ref()
                .map(|provider| provider.provider_type.as_str()),
            Some("glasswork_pro")
        );
        assert!(normalized.gr.embedding_model.is_none());
    }
}
