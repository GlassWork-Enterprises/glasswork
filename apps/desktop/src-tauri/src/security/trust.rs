use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use super::execution_policy::assess_shell;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum TrustPolicy {
    Auto,
    AskOnce,
    AlwaysAsk,
    Never,
}

impl TrustPolicy {
    fn as_str(&self) -> &str {
        match self {
            TrustPolicy::Auto => "auto",
            TrustPolicy::AskOnce => "ask_once",
            TrustPolicy::AlwaysAsk => "always_ask",
            TrustPolicy::Never => "never",
        }
    }

    fn from_str(s: &str) -> Self {
        match s {
            "auto" => TrustPolicy::Auto,
            "ask_once" | "askOnce" => TrustPolicy::AskOnce,
            "always_ask" | "alwaysAsk" => TrustPolicy::AlwaysAsk,
            "never" => TrustPolicy::Never,
            _ => TrustPolicy::AlwaysAsk,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum TrustDecision {
    Allowed,
    Denied,
    NeedsApproval,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditEntry {
    pub id: String,
    pub timestamp: String,
    pub session_id: String,
    pub tool_name: String,
    pub action: String,
    pub decision: String,
    pub details: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResourcePolicyKind {
    Path,
    Url,
}

impl ResourcePolicyKind {
    pub fn as_storage(self) -> &'static str {
        match self {
            ResourcePolicyKind::Path => "path",
            ResourcePolicyKind::Url => "url",
        }
    }

    pub fn from_storage(value: &str) -> Self {
        match value {
            "url" | "domain" => ResourcePolicyKind::Url,
            _ => ResourcePolicyKind::Path,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResourcePolicyEffect {
    Allow,
    Deny,
}

impl ResourcePolicyEffect {
    pub fn as_storage(self) -> &'static str {
        match self {
            ResourcePolicyEffect::Allow => "allow",
            ResourcePolicyEffect::Deny => "deny",
        }
    }

    pub fn from_storage(value: &str) -> Self {
        match value {
            "deny" | "block" => ResourcePolicyEffect::Deny,
            _ => ResourcePolicyEffect::Allow,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ResourcePolicyRule {
    pub id: String,
    pub kind: ResourcePolicyKind,
    pub effect: ResourcePolicyEffect,
    pub pattern: String,
    pub created_at: String,
}

/// Read-side facade tools whose Auto trust the ToolGate additionally binds
/// to the run's workbook scope. `inspect` takes an agent-supplied `target`,
/// so a name-keyed Auto policy is NOT sufficient on its own: model-backed
/// requests (query/render/check, or any request aimed at a resource id)
/// are demoted to approval unless the target resolves inside the Workbench
/// pre-binding (`AgentConfig::spreadsheet_model_scope(s)`) plus the
/// run-earned set of resources this run opened ITSELF (whose sandbox Read
/// check and, in unscoped runs, explicit approval are the consent
/// boundary). Paths inside the run's working directory are in scope
/// without a prior open. A prompt-injected foreign resource id still needs
/// the user (see `ToolGate::resource_scope_violation`). The mutating facade
/// (`spreadsheet_edit`) stays on explicit `AlwaysAsk`, like the
/// ledger-writing tools it replaced.
pub const RESOURCE_SCOPED_TRUSTED_TOOLS: [&str; 1] = ["inspect"];

pub struct TrustManager {
    policies: HashMap<String, TrustPolicy>,
    session_approvals: HashMap<String, bool>,
    audit_log: Vec<AuditEntry>,
    resource_policies: Vec<ResourcePolicyRule>,
    resource_policies_loaded: bool,
}

/// Retired tools whose stored trust policy carries over to the canonical
/// tools that replaced them. The retired name itself is never loaded.
const RETIRED_TOOL_SURFACES: [(&str, [&str; 5]); 2] = [
    ("docx_edit", glassdocx_agent::TOOL_NAMES),
    ("pptx_edit", glassslides_agent::TOOL_NAMES),
];

fn default_policies() -> HashMap<String, TrustPolicy> {
    let mut policies = HashMap::new();
    policies.insert("shell".to_string(), TrustPolicy::Auto);
    policies.insert("python".to_string(), TrustPolicy::Auto);
    policies.insert("search".to_string(), TrustPolicy::Auto);
    policies.insert("text_edit".to_string(), TrustPolicy::Auto);
    policies.insert("calculator".to_string(), TrustPolicy::Auto);
    policies.insert("todo_write".to_string(), TrustPolicy::Auto);
    policies.insert("skill_read".to_string(), TrustPolicy::Auto);
    for name in glassdocx_agent::TOOL_NAMES
        .into_iter()
        .chain(glassslides_agent::TOOL_NAMES)
    {
        policies.insert(name.to_string(), TrustPolicy::Auto);
    }
    // pdf_edit's successors (a stored pdf_edit policy moved to the writers
    // in migration 76).
    for name in glasspdf_agent::TOOL_NAMES {
        policies.insert(name.to_string(), TrustPolicy::Auto);
    }
    policies.insert(
        crate::agent::pdf_tools::PDF_EXPORT_TOOL.to_string(),
        TrustPolicy::Auto,
    );
    policies.insert("query_gr_book".to_string(), TrustPolicy::Auto);
    policies.insert("gr_sources".to_string(), TrustPolicy::Auto);
    // Run-scoped read-back of this run's own stored oversized results —
    // no external reach, session-bound by construction. Without an
    // explicit policy the AlwaysAsk fallback would prompt per PAGE in
    // Default mode and hard-deny in dont_ask, killing the retrieval half
    // of the bounded-results contract.
    policies.insert("result_slice".to_string(), TrustPolicy::Auto);
    // Run bookkeeping: appends only this run's output-selection event to
    // the conversation ledger, accepts only existing files this run
    // recorded, and modifies no user file. The final-answer round asks
    // for it, so the AlwaysAsk fallback would prompt on every run that
    // saves a file and hard-deny the selection in dont_ask. Its paths
    // still pass the sandbox Read check.
    policies.insert("artifact_outputs".to_string(), TrustPolicy::Auto);
    for tool in RESOURCE_SCOPED_TRUSTED_TOOLS {
        policies.insert(tool.to_string(), TrustPolicy::Auto);
    }
    // The mutating spreadsheet facade is ledger-writing: explicit
    // AlwaysAsk, same posture as the apply/export tools it replaced.
    policies.insert("spreadsheet_edit".to_string(), TrustPolicy::AlwaysAsk);
    // Connector calls reach external services (email, calendars, repos)
    // outside the sandbox: always show the arguments before they leave
    // the machine. Explicit here, though AlwaysAsk is also the fallback.
    policies.insert("connector_call".to_string(), TrustPolicy::AlwaysAsk);
    policies
}

impl TrustManager {
    pub fn new() -> Self {
        Self {
            policies: default_policies(),
            session_approvals: HashMap::new(),
            audit_log: Vec::new(),
            resource_policies: Vec::new(),
            resource_policies_loaded: false,
        }
    }

    /// Default tool policies and no resource rules, which it never loads
    /// from storage. For replaying a recorded run, which must decide the
    /// same way on every machine and beside every other test: the
    /// process-wide test database holds whatever rules the last test to
    /// open it added, and one path allow rule turns every other path into an
    /// approval prompt.
    #[cfg(test)]
    pub(crate) fn without_stored_resource_rules() -> Self {
        Self {
            resource_policies_loaded: true,
            ..Self::new()
        }
    }

    pub fn get_policies(&self) -> &HashMap<String, TrustPolicy> {
        &self.policies
    }

    pub fn hydrate_policies_from_storage(
        &mut self,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        self.hydrate_policy_values(crate::storage::trust_store::load_trust_policies()?);
        Ok(())
    }

    fn hydrate_policy_values(&mut self, stored: Vec<(String, String)>) {
        // Preserve an explicit legacy policy across each surface migration.
        // Stored canonical rows are applied by the loop below, after this
        // inheritance step, so an explicit per-canonical-tool policy wins.
        for (legacy, canonical) in RETIRED_TOOL_SURFACES {
            if let Some((_, policy)) = stored.iter().find(|(tool, _)| tool == legacy) {
                for name in canonical {
                    self.policies
                        .insert(name.to_string(), TrustPolicy::from_str(policy));
                }
            }
        }
        for (tool, policy_str) in stored {
            if !RETIRED_TOOL_SURFACES
                .iter()
                .any(|(legacy, _)| *legacy == tool)
            {
                self.policies
                    .insert(tool, TrustPolicy::from_str(&policy_str));
            }
        }
    }

    pub fn set_policy(
        &mut self,
        tool: String,
        policy: TrustPolicy,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        crate::storage::trust_store::save_trust_policy(&tool, policy.as_str())?;
        self.policies.insert(tool, policy);
        Ok(())
    }

    pub fn evaluate(&mut self, session_id: &str, tool_name: &str, action: &str) -> TrustDecision {
        let decision = self.decide(session_id, tool_name, action);
        self.log_audit(session_id, tool_name, action, &decision);
        decision
    }

    /// `evaluate` without the audit row: for re-checking a call whose
    /// decision the log already holds, where a second row would read as a
    /// second decision.
    pub fn decide(&mut self, session_id: &str, tool_name: &str, action: &str) -> TrustDecision {
        if let Some(resource_decision) = self.resource_policy_decision(tool_name, action) {
            return resource_decision;
        }

        let policy = self
            .policies
            .get(tool_name)
            .cloned()
            .unwrap_or(TrustPolicy::AlwaysAsk);

        let refined_policy = shell_policy_decision(tool_name, action)
            .or_else(|| gr_sources_decision(tool_name, action));

        match policy {
            TrustPolicy::Auto => refined_policy.unwrap_or(TrustDecision::Allowed),
            TrustPolicy::Never => TrustDecision::Denied,
            TrustPolicy::AskOnce => {
                let key = format!("{}:{}", session_id, tool_name);
                if self.session_approvals.get(&key).copied().unwrap_or(false) {
                    TrustDecision::Allowed
                } else {
                    TrustDecision::NeedsApproval
                }
            }
            TrustPolicy::AlwaysAsk => TrustDecision::NeedsApproval,
        }
    }

    pub fn approve_action(&mut self, session_id: &str, tool_name: &str) {
        let key = format!("{}:{}", session_id, tool_name);
        self.session_approvals.insert(key, true);
    }

    pub fn reject_action(&mut self, session_id: &str, tool_name: &str) {
        let key = format!("{}:{}", session_id, tool_name);
        self.session_approvals.insert(key, false);
    }

    pub fn clear_session_approvals(&mut self, session_id: &str) {
        self.session_approvals
            .retain(|k, _| !k.starts_with(&format!("{}:", session_id)));
    }

    pub fn get_audit_log(&self) -> &[AuditEntry] {
        &self.audit_log
    }

    pub fn get_resource_policies(&mut self) -> Vec<ResourcePolicyRule> {
        self.ensure_resource_policies_loaded();
        self.resource_policies.clone()
    }

    pub fn add_resource_policy(
        &mut self,
        kind: ResourcePolicyKind,
        effect: ResourcePolicyEffect,
        pattern: String,
    ) -> Result<ResourcePolicyRule, String> {
        self.ensure_resource_policies_loaded();
        let normalized = normalize_policy_pattern(kind, &pattern)?;
        let created_at = Utc::now().to_rfc3339();
        let id = format!(
            "{}-{}-{}",
            kind.as_storage(),
            effect.as_storage(),
            uuid::Uuid::new_v4()
        );
        let rule = ResourcePolicyRule {
            id,
            kind,
            effect,
            pattern: normalized,
            created_at,
        };
        crate::storage::trust::upsert_resource_policy(&rule)
            .map_err(|error| format!("Failed to save resource policy: {error}"))?;
        self.resource_policies.retain(|existing| {
            !(existing.kind == kind
                && existing.effect == effect
                && existing.pattern == rule.pattern)
        });
        self.resource_policies.push(rule.clone());
        Ok(rule)
    }

    pub fn remove_resource_policy(
        &mut self,
        kind: Option<ResourcePolicyKind>,
        id_or_pattern: &str,
    ) -> Result<usize, String> {
        self.ensure_resource_policies_loaded();
        let removed = crate::storage::trust::delete_resource_policy(id_or_pattern, kind)
            .map_err(|error| format!("Failed to delete resource policy: {error}"))?;
        self.resource_policies.retain(|rule| {
            if let Some(kind) = kind {
                if rule.kind != kind {
                    return true;
                }
            }
            rule.id != id_or_pattern && rule.pattern != id_or_pattern
        });
        Ok(removed)
    }

    fn ensure_resource_policies_loaded(&mut self) {
        if self.resource_policies_loaded {
            return;
        }
        match crate::storage::trust::list_resource_policies() {
            Ok(policies) => {
                self.resource_policies = policies;
                self.resource_policies_loaded = true;
            }
            Err(error) => {
                tracing::debug!("Resource policies not loaded yet: {}", error);
            }
        }
    }

    fn resource_policy_decision(&mut self, tool_name: &str, action: &str) -> Option<TrustDecision> {
        self.ensure_resource_policies_loaded();
        if self.resource_policies.is_empty() {
            return None;
        }

        let targets = extract_resource_targets(tool_name, action);
        if targets.paths.is_empty() && targets.urls.is_empty() {
            return None;
        }

        if targets.paths.iter().any(|target| {
            resource_denied(ResourcePolicyKind::Path, target, &self.resource_policies)
        }) || targets
            .urls
            .iter()
            .any(|target| resource_denied(ResourcePolicyKind::Url, target, &self.resource_policies))
        {
            return Some(TrustDecision::Denied);
        }

        let path_allowlist_active = self.resource_policies.iter().any(|rule| {
            rule.kind == ResourcePolicyKind::Path && rule.effect == ResourcePolicyEffect::Allow
        });
        if path_allowlist_active
            && targets.paths.iter().any(|target| {
                !resource_allowed(ResourcePolicyKind::Path, target, &self.resource_policies)
            })
        {
            return Some(TrustDecision::NeedsApproval);
        }

        let url_allowlist_active = self.resource_policies.iter().any(|rule| {
            rule.kind == ResourcePolicyKind::Url && rule.effect == ResourcePolicyEffect::Allow
        });
        if url_allowlist_active
            && targets.urls.iter().any(|target| {
                !resource_allowed(ResourcePolicyKind::Url, target, &self.resource_policies)
            })
        {
            return Some(TrustDecision::NeedsApproval);
        }

        None
    }

    fn log_audit(
        &mut self,
        session_id: &str,
        tool_name: &str,
        action: &str,
        decision: &TrustDecision,
    ) {
        let decision_str = format!("{:?}", decision);
        let entry = AuditEntry {
            id: uuid::Uuid::new_v4().to_string(),
            timestamp: Utc::now().to_rfc3339(),
            session_id: session_id.to_string(),
            tool_name: tool_name.to_string(),
            action: action.to_string(),
            decision: decision_str.clone(),
            details: None,
        };
        self.audit_log.push(entry);

        if let Err(error) = crate::storage::trust_store::save_audit_entry(
            session_id,
            tool_name,
            action,
            &decision_str,
            None,
        ) {
            tracing::warn!("Failed to persist trust audit entry: {}", error);
        }

        // Keep in-memory log bounded
        if self.audit_log.len() > 1000 {
            self.audit_log.drain(0..500);
        }
    }
}

impl Default for TrustManager {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Default)]
struct ResourceTargets {
    paths: Vec<String>,
    urls: Vec<String>,
}

fn extract_resource_targets(tool_name: &str, action: &str) -> ResourceTargets {
    let mut targets = ResourceTargets::default();
    let Ok(value) = serde_json::from_str::<serde_json::Value>(action) else {
        return targets;
    };

    if let Some(paths) = value
        .get("_host_paths")
        .and_then(serde_json::Value::as_array)
    {
        for path in paths.iter().filter_map(serde_json::Value::as_str) {
            push_unique(&mut targets.paths, path);
        }
    }
    for key in ["path", "output_path", "cwd", "folder", "folderPath"] {
        if let Some(path) = value.get(key).and_then(|item| item.as_str()) {
            push_unique(&mut targets.paths, path);
        }
    }

    for key in ["url", "base_url", "baseUrl"] {
        if let Some(url) = value.get(key).and_then(|item| item.as_str()) {
            push_unique(&mut targets.urls, url);
        }
    }

    if tool_name == "shell" {
        if let Some(command) = value.get("command").and_then(|item| item.as_str()) {
            for url in extract_urls_from_text(command) {
                push_unique(&mut targets.urls, &url);
            }
            for path in extract_paths_from_shell_text(command) {
                push_unique(&mut targets.paths, &path);
            }
        }
    }

    targets
}

fn push_unique(values: &mut Vec<String>, value: &str) {
    let trimmed = value.trim();
    if !trimmed.is_empty() && !values.iter().any(|existing| existing == trimmed) {
        values.push(trimmed.to_string());
    }
}

fn normalize_policy_pattern(kind: ResourcePolicyKind, pattern: &str) -> Result<String, String> {
    let trimmed = pattern.trim();
    if trimmed.is_empty() {
        return Err("Policy pattern cannot be empty.".to_string());
    }
    Ok(match kind {
        ResourcePolicyKind::Path => expand_home(trimmed),
        ResourcePolicyKind::Url => normalize_domain_pattern(trimmed),
    })
}

fn expand_home(value: &str) -> String {
    if let Some(rest) = value.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest).to_string_lossy().to_string();
        }
    }
    value.to_string()
}

fn normalize_domain_pattern(value: &str) -> String {
    let trimmed = value.trim().trim_end_matches('/');
    let host = if let Ok(url) = url::Url::parse(trimmed) {
        url.host_str().unwrap_or(trimmed).to_string()
    } else {
        trimmed
            .trim_start_matches("http://")
            .trim_start_matches("https://")
            .split('/')
            .next()
            .unwrap_or(trimmed)
            .to_string()
    };
    host.trim_start_matches("*.").to_ascii_lowercase()
}

fn resource_denied(
    kind: ResourcePolicyKind,
    target: &str,
    policies: &[ResourcePolicyRule],
) -> bool {
    policies.iter().any(|rule| {
        rule.kind == kind
            && rule.effect == ResourcePolicyEffect::Deny
            && resource_pattern_matches(kind, &rule.pattern, target)
    })
}

fn resource_allowed(
    kind: ResourcePolicyKind,
    target: &str,
    policies: &[ResourcePolicyRule],
) -> bool {
    policies.iter().any(|rule| {
        rule.kind == kind
            && rule.effect == ResourcePolicyEffect::Allow
            && resource_pattern_matches(kind, &rule.pattern, target)
    })
}

fn resource_pattern_matches(kind: ResourcePolicyKind, pattern: &str, target: &str) -> bool {
    match kind {
        ResourcePolicyKind::Path => path_pattern_matches(pattern, target),
        ResourcePolicyKind::Url => domain_pattern_matches(pattern, target),
    }
}

fn path_pattern_matches(pattern: &str, target: &str) -> bool {
    let target = expand_home(target);
    let pattern = expand_home(pattern);
    if pattern == "*" {
        return true;
    }
    if pattern.contains('*') {
        return wildcard_match(&pattern, &target);
    }

    let target_path = std::path::PathBuf::from(&target);
    let pattern_path = std::path::PathBuf::from(&pattern);
    target_path.starts_with(&pattern_path) || target.starts_with(&pattern) || target == pattern
}

fn domain_pattern_matches(pattern: &str, target: &str) -> bool {
    let pattern = normalize_domain_pattern(pattern);
    if pattern == "*" {
        return true;
    }
    let target = normalize_domain_pattern(target);
    if pattern.contains('*') {
        return wildcard_match(&pattern, &target);
    }
    target == pattern || target.ends_with(&format!(".{pattern}"))
}

fn wildcard_match(pattern: &str, value: &str) -> bool {
    let parts = pattern.split('*').collect::<Vec<_>>();
    if parts.len() == 1 {
        return pattern == value;
    }

    let mut remainder = value;
    if let Some(first) = parts.first() {
        if !first.is_empty() {
            let Some(stripped) = remainder.strip_prefix(first) else {
                return false;
            };
            remainder = stripped;
        }
    }

    for part in parts.iter().skip(1).take(parts.len().saturating_sub(2)) {
        if part.is_empty() {
            continue;
        }
        let Some(index) = remainder.find(part) else {
            return false;
        };
        remainder = &remainder[index + part.len()..];
    }

    if let Some(last) = parts.last() {
        if !last.is_empty() {
            return remainder.ends_with(last);
        }
    }
    true
}

fn extract_urls_from_text(value: &str) -> Vec<String> {
    value
        .split_whitespace()
        .filter_map(|token| {
            let trimmed = token.trim_matches(|c: char| {
                matches!(
                    c,
                    '"' | '\'' | '(' | ')' | '[' | ']' | '{' | '}' | ',' | ';'
                )
            });
            if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                Some(trimmed.to_string())
            } else {
                None
            }
        })
        .collect()
}

fn extract_paths_from_shell_text(value: &str) -> Vec<String> {
    value
        .split_whitespace()
        .filter_map(|token| {
            let trimmed = token.trim_matches(|c: char| {
                matches!(
                    c,
                    '"' | '\'' | '(' | ')' | '[' | ']' | '{' | '}' | ',' | ';' | ':'
                )
            });
            if trimmed.starts_with('/') || trimmed.starts_with("~/") || trimmed.starts_with("./") {
                Some(trimmed.to_string())
            } else {
                None
            }
        })
        .collect()
}

/// Action-refined trust for `gr_sources`: adds run without approval (the
/// source policy gates them internally, fail-closed), but removal deletes
/// a source and all derived index data — re-adding is a full re-ingest
/// under a NEW id, so old citations never re-link. The ToolGate exempts
/// one case from this demotion: removing a source whose ingestion job the
/// SAME run queued (`same_run_gr_source_removal` — the add was the
/// consent). Every other agent-driven removal asks the user.
fn gr_sources_decision(tool_name: &str, action: &str) -> Option<TrustDecision> {
    if tool_name != "gr_sources" {
        return None;
    }
    let parsed: serde_json::Value = serde_json::from_str(action).ok()?;
    let is_remove = parsed
        .get("action")
        .and_then(|value| value.as_str())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("remove"));
    is_remove.then_some(TrustDecision::NeedsApproval)
}

fn shell_policy_decision(tool_name: &str, action: &str) -> Option<TrustDecision> {
    if tool_name != "shell" {
        return None;
    }
    let command = serde_json::from_str::<serde_json::Value>(action)
        .ok()
        .and_then(|value| {
            value
                .get("command")
                .and_then(|command| command.as_str())
                .map(str::to_string)
        })?;
    let policy = assess_shell("Workroom", &command);
    if policy.requires_trust {
        Some(TrustDecision::NeedsApproval)
    } else {
        Some(TrustDecision::Allowed)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn legacy_pptx_policy_migration_preserves_denials_and_explicit_canonical_overrides() {
        let mut manager = super::TrustManager::new();
        manager.hydrate_policy_values(vec![
            ("pptx_edit".into(), "never".into()),
            ("inspect_pptx".into(), "alwaysAsk".into()),
        ]);
        for name in [
            "open_pptx",
            "apply_pptx_edits",
            "verify_pptx_edits",
            "save_pptx",
        ] {
            assert_eq!(
                manager.get_policies().get(name),
                Some(&super::TrustPolicy::Never),
                "{name} lost the stored pptx_edit denial"
            );
        }
        assert_eq!(
            manager.get_policies().get("inspect_pptx"),
            Some(&super::TrustPolicy::AlwaysAsk)
        );
        assert!(!manager.get_policies().contains_key("pptx_edit"));
        // With nothing stored, the canonical tools keep pptx_edit's default.
        let fresh = super::TrustManager::new();
        for name in glassslides_agent::TOOL_NAMES {
            assert_eq!(
                fresh.get_policies().get(name),
                Some(&super::TrustPolicy::Auto)
            );
        }
        assert!(!fresh.get_policies().contains_key("pptx_edit"));
    }

    #[test]
    fn legacy_docx_policy_migration_preserves_denials_and_explicit_canonical_overrides() {
        let mut manager = super::TrustManager::new();
        manager.hydrate_policy_values(vec![
            ("docx_edit".into(), "never".into()),
            ("inspect_docx".into(), "alwaysAsk".into()),
        ]);
        assert_eq!(
            manager.get_policies().get("save_docx"),
            Some(&super::TrustPolicy::Never)
        );
        assert_eq!(
            manager.get_policies().get("apply_docx_edits"),
            Some(&super::TrustPolicy::Never)
        );
        assert_eq!(
            manager.get_policies().get("inspect_docx"),
            Some(&super::TrustPolicy::AlwaysAsk)
        );
        assert!(!manager.get_policies().contains_key("docx_edit"));
        let targets = super::extract_resource_targets(
            "save_docx",
            r#"{"docx_id":"docx-1","_host_paths":["/private/doc.docx"]}"#,
        );
        assert_eq!(targets.paths, vec!["/private/doc.docx"]);
    }

    use super::*;

    #[test]
    fn local_document_read_is_trusted_by_default() {
        let mut trust = TrustManager::new();
        let decision = trust.evaluate("session", "inspect", r#"{"target":"/tmp/report.docx"}"#);

        assert_eq!(decision, TrustDecision::Allowed);
    }

    #[test]
    fn auto_shell_policy_still_requires_approval_for_write_commands() {
        let mut trust = TrustManager::new();
        trust
            .policies
            .insert("shell".to_string(), TrustPolicy::Auto);

        let read = trust.evaluate("session", "shell", r#"{"command":"ls -la"}"#);
        let write = trust.evaluate("session", "shell", r#"{"command":"git add ."}"#);

        assert_eq!(read, TrustDecision::Allowed);
        assert_eq!(write, TrustDecision::NeedsApproval);
    }

    #[test]
    fn spreadsheet_facade_read_side_is_trusted_and_write_side_asks() {
        let mut trust = TrustManager::new();
        for tool in RESOURCE_SCOPED_TRUSTED_TOOLS {
            assert_eq!(
                trust.evaluate("session", tool, "{}"),
                TrustDecision::Allowed,
                "{tool} should not require approval"
            );
        }
        // Ledger writes still ask — the Workmate chat dock's approval
        // prompt covers spreadsheet_edit, explicitly (not via fallback).
        assert_eq!(
            trust.evaluate("session", "spreadsheet_edit", "{}"),
            TrustDecision::NeedsApproval
        );
    }

    #[test]
    fn basic_chat_tools_are_trusted_by_default() {
        let mut trust = TrustManager::new();
        for tool in ["inspect", "search", "calculator"] {
            assert_eq!(
                trust.evaluate("chat-session", tool, "{}"),
                TrustDecision::Allowed,
                "{tool} should not require approval"
            );
        }
    }

    /// Run bookkeeping tools are explicit Auto: the AlwaysAsk fallback
    /// would prompt in Default mode and deny in dont_ask.
    #[test]
    fn run_bookkeeping_tools_are_trusted_by_default() {
        let mut trust = TrustManager::new();
        for tool in ["result_slice", "artifact_outputs"] {
            assert_eq!(
                trust.get_policies().get(tool),
                Some(&TrustPolicy::Auto),
                "{tool} must not fall back to AlwaysAsk"
            );
            assert_eq!(
                trust.evaluate("session", tool, "{}"),
                TrustDecision::Allowed,
                "{tool} should not require approval"
            );
        }
    }

    #[test]
    fn domain_policy_matches_subdomains() {
        assert!(domain_pattern_matches(
            "federalreserve.gov",
            "https://www.federalreserve.gov/releases"
        ));
        assert!(!domain_pattern_matches(
            "federalreserve.gov",
            "https://example.com"
        ));
    }

    #[test]
    fn path_policy_matches_prefixes() {
        assert!(path_pattern_matches("/tmp/work", "/tmp/work/src/main.rs"));
        assert!(!path_pattern_matches("/tmp/work", "/tmp/other/main.rs"));
    }
}
