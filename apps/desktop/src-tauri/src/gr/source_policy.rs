use crate::storage::gr::{self, GrSourcePolicy};

/// Source-policy gate for user-driven adds (dialog commands and queued
/// ingestion jobs). URL sources are refused only when web access is off or
/// the domain is explicitly blocked — a user adding a source is itself an
/// act of trust, so the approved-domain allowlist does not apply.
pub(crate) fn validate_source_policy(
    project_id: &str,
    source_kind: &str,
    locator: Option<&str>,
) -> Result<(), String> {
    let policy = load_source_policy(project_id)?;
    validate_non_url_kinds(&policy, source_kind)?;
    if source_kind == "url" {
        let locator = locator.unwrap_or_default();
        if policy.web_access == "off" {
            return Err("URL sources are disabled by this project source policy.".to_string());
        }
        if gr::domain_blocked_by_policy(locator, &policy) {
            return Err("This URL's domain is blocked by this project source policy.".to_string());
        }
    }
    Ok(())
}

/// Strict variant used by the agent's source-add tool: URL sources must also
/// pass the approved-domain allowlist. Security path — because indexed web
/// sources auto-trust their domains, an unrestricted agent add would let the
/// agent expand its own fetch allowlist.
pub(crate) fn validate_source_policy_strict(
    project_id: &str,
    source_kind: &str,
    locator: Option<&str>,
) -> Result<(), String> {
    let policy = load_source_policy(project_id)?;
    validate_non_url_kinds(&policy, source_kind)?;
    if source_kind == "url" {
        let locator = locator.unwrap_or_default();
        if !gr::domain_allowed_by_policy(locator, &policy) {
            if policy.web_access == "off" {
                return Err("URL sources are disabled by this project source policy.".to_string());
            }
            if policy.allowed_domains.is_empty() && policy.web_access == "approved_domains" {
                return Err("Add an approved web domain before importing URL sources.".to_string());
            }
            return Err(
                "This URL is outside the approved web domains for this project.".to_string(),
            );
        }
    }
    Ok(())
}

fn load_source_policy(project_id: &str) -> Result<GrSourcePolicy, String> {
    gr::get_source_policy(project_id).map_err(|e| format!("Failed to load source policy: {e}"))
}

fn validate_non_url_kinds(policy: &GrSourcePolicy, source_kind: &str) -> Result<(), String> {
    match source_kind {
        "text" if !policy.allow_pasted_text => {
            Err("Pasted text sources are disabled by this project source policy.".to_string())
        }
        "file" if !policy.allow_local_files => Err(
            "Local file and folder sources are disabled by this project source policy.".to_string(),
        ),
        "cloud" if policy.connector_access == "off" => {
            Err("Cloud connector sources are disabled by this project source policy.".to_string())
        }
        _ => Ok(()),
    }
}
