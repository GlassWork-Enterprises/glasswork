use serde::{Deserialize, Serialize};

use super::bash_allowlist::{self, BashRule};
use super::types::PermissionMode;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentRunProfile {
    #[default]
    #[serde(alias = "cody", alias = "local_coding")]
    Workroom,
    /// Grounded Research. The `knowledge*` aliases are compatibility-only
    /// for pre-rename payloads and saved run metadata.
    #[serde(alias = "knowledge", alias = "knowledge_lm")]
    GroundedResearch,
    /// Workbench runs drive the artifact surface's agent dock (SURFACE_IDS
    /// in src/lib/surfaces.ts) and reuse Workroom's component stack. The
    /// aliases keep pre-rename payloads and saved run metadata working.
    #[serde(alias = "workmate", alias = "data_analyst")]
    Workbench,
    /// Project-independent, read-only general chat. The profile deliberately
    /// exposes only a small web-and-calculation tool surface.
    Chat,
    /// Autonomous coding in the selected project folder. Code runs are
    /// Workroom-owned (same surface, same launch path) but carry a
    /// five-tool ceiling in `tool_registry::policy_for` — no Office
    /// writers, no research, no connectors, and no task-list tool.
    ///
    /// Deliberately NO serde aliases: `cody` and `local_coding` are retired
    /// Workroom ids, and saved runs carrying them must keep resolving to
    /// Workroom. Re-pointing them here would silently change the mode — and
    /// the tool surface — of every run recorded before this profile existed.
    Code,
}

/// One attachment the user dropped into the chat composer. Image
/// attachments are materialized into `Message.images` at run start;
/// bytes come from `data_base64` when present, otherwise from `path`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatAttachmentPayload {
    pub kind: String,
    pub label: String,
    #[serde(default)]
    pub mime: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub data_base64: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentConfig {
    pub provider_type: String,
    pub model: String,
    /// Runtime-resolved model window. Primarily used for local models whose
    /// configured `num_ctx` cannot be known from the static catalog.
    #[serde(default)]
    pub context_window_tokens: Option<u32>,
    pub api_key: Option<String>,
    pub base_url: Option<String>,
    /// Optional turn ceiling in the wire-compatible numeric field. Zero (or
    /// omission) means no turn-count cap; cancellation and spend limits remain.
    #[serde(default)]
    pub max_iterations: u32,
    /// Optional run-wide ceiling on executed tool calls. Calls beyond the
    /// ceiling receive a structured in-band error so the model can finish
    /// from evidence already gathered without performing more side effects.
    #[serde(default)]
    pub max_tool_calls: Option<u32>,
    pub tools: Vec<String>,
    #[serde(default)]
    pub permission_mode: Option<PermissionMode>,
    #[serde(default)]
    pub working_directory: Option<String>,
    /// The copy of the project this run works in, when it has one. The engine
    /// settles it when the run ends (`commands/run_copy.rs`).
    #[serde(default)]
    pub run_copy: Option<crate::git::GitWorktreeRunCopy>,
    #[serde(default)]
    pub project_id: Option<String>,
    /// Product behaviour profile for the run. This replaces one-off mode
    /// booleans; Grounded Research selects the grounded research
    /// contract and durable GR book storage.
    #[serde(default)]
    pub profile: Option<AgentRunProfile>,
    /// Per-command Bash allowlist consulted before the `shell` tool
    /// runs. First matching rule wins; default rules cover safe dev
    /// commands (pnpm/cargo/git read-only) and gate destructive ones
    /// (git push, rm, sudo, brew install, etc.) behind approval.
    /// Defaults to `bash_allowlist::default_rules()` when empty.
    #[serde(default)]
    pub bash_allowlist: Vec<BashRule>,
    /// Subagent depth (Commit 7 of the SDK-ideas push). Top-level
    /// runs leave this `None` (treated as 0); subagent runs receive
    /// `parent_depth + 1`. The spawn tool refuses past MAX_DEPTH (2).
    #[serde(default)]
    pub subagent_depth: Option<u32>,
    /// When this is a subagent run, the parent's session id. Used to
    /// link the child's ExecutionTrace back to the parent.
    #[serde(default)]
    pub parent_session_id: Option<String>,
    /// Durable conversation/session allowance for app-owned model requests.
    /// Production transport reserves bounded costs before every attempt;
    /// unknown prices/routes fail closed. Followups share the allowance even
    /// if this field is omitted. The desktop uses the persisted settings
    /// default for a new conversation when this explicit cap is omitted.
    /// This is not an OS spending sandbox for arbitrary external programs.
    #[serde(default)]
    pub max_budget_usd: Option<f64>,
    /// Enabled prompt-fragment extensions for this run. The core only asks
    /// the extension host for prompt fragments matching these ids.
    #[serde(default)]
    pub prompt_extension_ids: Vec<String>,
    /// Backend conversation ledger thread receiving durable run events.
    #[serde(default)]
    pub conversation_thread_id: Option<String>,
    /// Backend conversation ledger run receiving durable run events.
    #[serde(default)]
    pub conversation_run_id: Option<String>,
    /// The pre-bound spreadsheet model this run may touch without approval.
    ///
    /// `spreadsheet_model_*` tools take an agent-supplied `modelId`
    /// argument, so a name-keyed Auto trust policy alone would let a
    /// prompt-injected run read or recalculate ANY imported workbook.
    /// Workbench sets this to the open session's model id when it starts a
    /// run; the `ToolGate` then honours Auto trust for spreadsheet-model
    /// calls only when `args.modelId` is in scope. Workroom/GR bind their
    /// project-attached sources through `spreadsheet_model_scopes` below and
    /// can also earn scope dynamically through an approved import; any other
    /// model id stays behind explicit approval.
    #[serde(default)]
    pub spreadsheet_model_scope: Option<String>,
    /// Project-attached live spreadsheet sources trusted for this run.
    /// Workroom and Grounded Research can bind more than one source; the
    /// singular field remains the active Workbench workbook for export defaults.
    #[serde(default)]
    pub spreadsheet_model_scopes: Vec<String>,
    /// Per-request token budget override for the provider's rate ceiling
    /// (C5 preflight). Overrides the conservative per-provider default in
    /// `context_window::provider_request_budget_tokens` in BOTH
    /// directions; `None` uses that default.
    #[serde(default)]
    pub provider_request_budget_tokens: Option<u32>,
    /// Estimated tokens retained as tool evidence before batched stale-result
    /// pruning, independent of a large model window. Recent messages stay
    /// protected; None uses the window-scaled default (at most 64k).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_evidence_budget_tokens: Option<u32>,
    /// Attachments from the chat composer for this run. Image
    /// attachments ride the first user message as vision input.
    #[serde(default)]
    pub attachments: Vec<ChatAttachmentPayload>,
    /// The files open in the Workbench session that started this run: its
    /// source file and the newest version this conversation saved beside
    /// it. The user opened them, so the run reads them without asking
    /// wherever they are on disk; writing beside them still asks. Only the
    /// Workbench UI sets this, as only the composer sets `attachments`.
    #[serde(default)]
    pub workbench_files: Vec<String>,
    /// Natural-language constraints pinned at run start. Re-injected
    /// into the system prompt every turn so they survive compaction.
    #[serde(default)]
    pub pinned_constraints: Vec<String>,
    /// The effort level saved for this run's model. The run reads it from
    /// settings when it starts (`commands/simple_loop.rs`), never from IPC.
    #[serde(skip)]
    pub reasoning_effort: Option<crate::model_catalog::ReasoningEffort>,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            provider_type: "ollama".to_string(),
            model: "gemma4:e4b".to_string(),
            context_window_tokens: None,
            api_key: None,
            base_url: None,
            max_iterations: 0,
            max_tool_calls: None,
            tools: vec![
                "shell".to_string(),
                "file_read".to_string(),
                "file_write".to_string(),
                "calculator".to_string(),
            ],
            permission_mode: None,
            working_directory: None,
            run_copy: None,
            project_id: None,
            profile: None,
            bash_allowlist: Vec::new(),
            max_budget_usd: None,
            subagent_depth: None,
            parent_session_id: None,
            prompt_extension_ids: Vec::new(),
            conversation_thread_id: None,
            conversation_run_id: None,
            spreadsheet_model_scope: None,
            spreadsheet_model_scopes: Vec::new(),
            provider_request_budget_tokens: None,
            tool_evidence_budget_tokens: None,
            attachments: Vec::new(),
            workbench_files: Vec::new(),
            pinned_constraints: Vec::new(),
            reasoning_effort: None,
        }
    }
}

impl AgentConfig {
    /// The permission mode the gate, the manifest and the prompt all read,
    /// defaulting to `Default` when unset. A Code run never runs
    /// promptless: `Auto` narrows to `AcceptEdits` whatever the
    /// caller sent, so deletes and the git commands that discard work keep
    /// asking. `Plan` and `DontAsk` are narrower still and pass through.
    pub fn effective_permission_mode(&self) -> PermissionMode {
        let requested = self.permission_mode.unwrap_or(PermissionMode::Default);
        if self.profile != Some(AgentRunProfile::Code) {
            return requested;
        }
        match requested {
            PermissionMode::Auto => PermissionMode::AcceptEdits,
            PermissionMode::Default
            | PermissionMode::AcceptEdits
            | PermissionMode::Plan
            | PermissionMode::DontAsk => requested,
        }
    }

    /// Apply the Glass Box switch at run start. The backend owns it: the
    /// webview's copy of the setting can be stale or never have loaded, and
    /// a run it then sends as `auto` must still launch Ask-first. With "Ask
    /// before acting" on, a promptless request narrows to `Default` unless
    /// the run's project is itself full-access. `Plan` and `DontAsk` are
    /// narrower already and pass through.
    pub fn apply_ask_before_acting(&mut self, ask_before_acting: bool, project_full_access: bool) {
        if !ask_before_acting || project_full_access {
            return;
        }
        if matches!(
            self.permission_mode,
            Some(PermissionMode::Auto | PermissionMode::AcceptEdits)
        ) {
            self.permission_mode = None;
        }
    }

    /// The active Bash allowlist for this run. Returns the user's
    /// configured rules, or the default set when none are configured.
    /// Cheap to call repeatedly — both branches return owned `Vec`s
    /// the executor can consult without holding a long-lived borrow
    /// on `&self`.
    pub fn active_bash_allowlist(&self) -> Vec<BashRule> {
        if self.bash_allowlist.is_empty() {
            bash_allowlist::default_rules()
        } else {
            self.bash_allowlist.clone()
        }
    }
}

impl AgentRunProfile {
    /// Parse a profile identifier from its wire string, absorbing the same
    /// legacy aliases the serde attributes above accept so pre-rename
    /// command payloads and saved run metadata keep working byte-for-byte.
    /// Named `parse` (not `from_str`) so we don't shadow the
    /// `std::str::FromStr` trait without implementing it.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "workroom" | "cody" | "local_coding" => Some(Self::Workroom),
            "grounded_research" | "knowledge" | "knowledge_lm" => Some(Self::GroundedResearch),
            "workbench" | "workmate" | "data_analyst" => Some(Self::Workbench),
            "chat" => Some(Self::Chat),
            "code" => Some(Self::Code),
            _ => None,
        }
    }

    pub fn uses_durable_gr_book(self) -> bool {
        matches!(self, Self::GroundedResearch)
    }

    /// Work agent mode doing the work rather than planning it: the only runs
    /// whose completion the loop supervises (the turn-budget checkpoint and
    /// the completion review). Plan mode delivers a plan, not artifacts, and
    /// the other profiles carry their own completion contracts.
    pub fn executes_work(self, permission_mode: PermissionMode) -> bool {
        self == Self::Workroom && permission_mode != PermissionMode::Plan
    }

    /// Whether the run should receive local repository instructions and
    /// inferred target-path context. Workbench is artifact-bound rather than
    /// repository-bound: injecting the surrounding repo and home path into a
    /// workbook question both wastes context and leaks unrelated identity
    /// clues. Code is the most repository-bound profile there is — AGENTS.md
    /// reaches the model through exactly this flag.
    pub fn uses_repo_context(self) -> bool {
        matches!(self, Self::Workroom | Self::Code)
    }

    /// Backend storage grouping for runs, not the UI surface: the Workbench
    /// profile drives the Workbench surface in the frontend (SURFACE_IDS in
    /// src/lib/surfaces.ts) but its runs are stored under "workroom".
    pub fn surface_id(self) -> &'static str {
        match self {
            Self::Workroom => "workroom",
            Self::GroundedResearch => "workroom",
            Self::Workbench => "workroom",
            Self::Chat => "workroom",
            // Code is a Workroom mode: its sessions live in the Workroom
            // sidebar and load through the Workroom run history.
            Self::Code => "workroom",
        }
    }

    pub fn profile_id(self) -> &'static str {
        match self {
            Self::Workroom => "workroom",
            Self::GroundedResearch => "grounded_research",
            Self::Workbench => "workbench",
            Self::Chat => "chat",
            Self::Code => "code",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Browser search is the only web search route. Saved runs and older
    /// frontends may still name the retired provider-search route; they must
    /// load as browser search, and the field is dropped on the next write.
    #[test]
    fn retired_search_mode_loads_as_browser_search() {
        for mode in ["browser_default", "selected_provider_api"] {
            let mut legacy = serde_json::to_value(AgentConfig::default()).unwrap();
            legacy["webSearchMode"] = mode.into();
            let config: AgentConfig = serde_json::from_value(legacy).unwrap();
            let written = serde_json::to_value(&config).unwrap();
            assert!(written.get("webSearchMode").is_none(), "{mode} survived");
        }
        let frontend = include_str!("../../../src/lib/ipc/agent.ts");
        assert!(
            !frontend.contains("webSearchMode"),
            "SEARCH MODE LOCK: the frontend still sends a search route"
        );
    }

    /// Only Code is capped, and only the promptless modes narrow: Plan and
    /// DontAsk are stricter than AcceptEdits, so narrowing them would widen
    /// the run.
    #[test]
    fn code_caps_the_promptless_modes_at_accept_edits() {
        use PermissionMode::*;
        let effective = |profile: Option<AgentRunProfile>, mode: PermissionMode| {
            AgentConfig {
                profile,
                permission_mode: Some(mode),
                ..AgentConfig::default()
            }
            .effective_permission_mode()
        };
        let code = Some(AgentRunProfile::Code);
        for (requested, expected) in [
            (Auto, AcceptEdits),
            (Default, Default),
            (AcceptEdits, AcceptEdits),
            (Plan, Plan),
            (DontAsk, DontAsk),
        ] {
            assert_eq!(effective(code, requested), expected, "Code {requested:?}");
        }
        assert_eq!(effective(Some(AgentRunProfile::Workroom), Auto), Auto);
        assert_eq!(effective(None, Auto), Auto);
    }

    #[test]
    fn default_has_no_turn_count_cap() {
        assert_eq!(AgentConfig::default().max_iterations, 0);
        let mut wire = serde_json::to_value(AgentConfig::default()).unwrap();
        wire.as_object_mut().unwrap().remove("maxIterations");
        assert_eq!(
            serde_json::from_value::<AgentConfig>(wire.clone())
                .unwrap()
                .max_iterations,
            0
        );
        wire["maxIterations"] = serde_json::json!(25);
        assert_eq!(
            serde_json::from_value::<AgentConfig>(wire)
                .unwrap()
                .max_iterations,
            25
        );
    }

    /// Interactive surfaces must not silently reintroduce a frontend cap.
    #[test]
    fn interactive_launches_agree_with_the_uncapped_default() {
        for source in [
            include_str!("../../../src/lib/services/workroomRunService.ts"),
            include_str!("../../../src/lib/services/workbenchService.ts"),
            include_str!("../../../src/lib/services/grRunService.ts"),
            include_str!("../../../src/lib/services/generalChatService.ts"),
        ] {
            assert!(source.contains("maxIterations: 0,"));
        }
    }

    #[test]
    fn old_config_json_without_attachments_or_pinned_constraints_deserializes() {
        // Persisted configs from builds before the attachments /
        // pinnedConstraints fields must keep deserializing.
        let json = serde_json::json!({
            "providerType": "anthropic",
            "model": "claude-sonnet-4-6",
            "apiKey": null,
            "baseUrl": null,
            "maxIterations": 25,
            "tools": ["shell"],
        });
        let config: AgentConfig = serde_json::from_value(json).expect("old JSON deserializes");
        assert!(config.attachments.is_empty());
        assert!(config.pinned_constraints.is_empty());
    }

    #[test]
    fn ask_before_acting_narrows_a_promptless_request_unless_the_project_is_full_access() {
        let launched = |mode, ask, full| {
            let mut config = AgentConfig {
                permission_mode: mode,
                ..AgentConfig::default()
            };
            config.apply_ask_before_acting(ask, full);
            config.effective_permission_mode()
        };
        for promptless in [PermissionMode::Auto, PermissionMode::AcceptEdits] {
            assert_eq!(
                launched(Some(promptless), true, false),
                PermissionMode::Default
            );
            assert_eq!(launched(Some(promptless), true, true), promptless);
            assert_eq!(launched(Some(promptless), false, false), promptless);
        }
        for narrower in [PermissionMode::Plan, PermissionMode::DontAsk] {
            assert_eq!(launched(Some(narrower), true, false), narrower);
        }
        assert_eq!(launched(None, true, false), PermissionMode::Default);
    }

    #[test]
    fn legacy_permission_level_payloads_are_ignored_and_fail_closed() {
        for level in ["full_access", "standard"] {
            let json = serde_json::json!({
                "providerType": "anthropic",
                "model": "claude-sonnet-4-6",
                "apiKey": null,
                "baseUrl": null,
                "maxIterations": 25,
                "tools": ["shell"],
                "permissionLevel": level,
            });

            let config: AgentConfig =
                serde_json::from_value(json).expect("legacy JSON deserializes");

            assert_eq!(config.permission_mode, None, "{level}");
            assert_eq!(
                config.effective_permission_mode(),
                PermissionMode::Default,
                "{level}"
            );
            let serialized = serde_json::to_value(config).expect("config serializes");
            assert!(serialized.get("permissionLevel").is_none(), "{level}");
        }
    }

    #[test]
    fn explicit_bypass_permission_mode_is_refused() {
        let json = serde_json::json!({
            "providerType": "anthropic",
            "model": "claude-sonnet-4-6",
            "apiKey": null,
            "baseUrl": null,
            "maxIterations": 25,
            "tools": ["shell"],
            "permissionMode": "bypass",
        });

        assert!(serde_json::from_value::<AgentConfig>(json).is_err());
    }

    #[test]
    fn profile_parse_agrees_with_serde_aliases() {
        for wire in [
            "workroom",
            "cody",
            "local_coding",
            "grounded_research",
            "knowledge",
            "knowledge_lm",
            "workbench",
            "workmate",
            "data_analyst",
            "chat",
            "code",
        ] {
            let parsed = AgentRunProfile::parse(wire)
                .unwrap_or_else(|| panic!("parse rejected wire string {wire}"));
            let deserialized: AgentRunProfile =
                serde_json::from_value(serde_json::Value::String(wire.to_string()))
                    .unwrap_or_else(|e| panic!("serde rejected wire string {wire}: {e}"));
            assert_eq!(parsed, deserialized, "parse/serde disagree on {wire}");
        }
        assert_eq!(AgentRunProfile::parse("unknown"), None);
    }

    /// The Code profile arrived long after `cody` / `local_coding` were
    /// retired. Both ids are Workroom's, and every saved run and command
    /// payload carrying one must keep resolving to Workroom — pointing them
    /// at Code would silently re-scope those runs to Code's narrow ceiling.
    #[test]
    fn retired_coding_aliases_still_resolve_to_workroom_not_code() {
        for wire in ["cody", "local_coding"] {
            assert_eq!(
                AgentRunProfile::parse(wire),
                Some(AgentRunProfile::Workroom)
            );
            let deserialized: AgentRunProfile =
                serde_json::from_value(serde_json::Value::String(wire.to_string()))
                    .expect("legacy alias deserializes");
            assert_eq!(deserialized, AgentRunProfile::Workroom);
        }
    }

    #[test]
    fn code_is_a_workroom_owned_profile_with_its_own_id() {
        assert_eq!(AgentRunProfile::Code.profile_id(), "code");
        assert_eq!(AgentRunProfile::Code.surface_id(), "workroom");
        assert_eq!(
            serde_json::to_value(AgentRunProfile::Code).expect("serializes"),
            serde_json::Value::String("code".to_string())
        );
        // Code is a coding surface, not a research one.
        assert!(!AgentRunProfile::Code.uses_durable_gr_book());
    }

    #[test]
    fn profile_ids_are_unique() {
        let ids = [
            AgentRunProfile::Workroom,
            AgentRunProfile::GroundedResearch,
            AgentRunProfile::Workbench,
            AgentRunProfile::Chat,
            AgentRunProfile::Code,
        ]
        .map(AgentRunProfile::profile_id);
        let mut sorted = ids.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), ids.len(), "duplicate profile ids: {ids:?}");
        // Each id round-trips through the parser it feeds.
        for id in ids {
            assert!(AgentRunProfile::parse(id).is_some(), "parse rejects {id}");
        }
    }

    #[test]
    fn only_project_work_profiles_receive_repo_context() {
        assert!(AgentRunProfile::Workroom.uses_repo_context());
        // AGENTS.md reaches a coding run through exactly this flag.
        assert!(AgentRunProfile::Code.uses_repo_context());
        assert!(!AgentRunProfile::Workbench.uses_repo_context());
        assert!(!AgentRunProfile::GroundedResearch.uses_repo_context());
        assert!(!AgentRunProfile::Chat.uses_repo_context());
    }
}
