use super::gr::{GrSource, GrSourcePolicy};

pub(crate) fn source_allowed_by_policy(
    source: &GrSource,
    policy: &GrSourcePolicy,
    project_web_domains: &[String],
) -> bool {
    if is_cloud_source(source) {
        return policy.connector_access != "off";
    }
    if is_web_source(source) {
        return domain_allowed(&source.locator, policy, project_web_domains);
    }
    if source.source_type == "note" || source.locator == "manual:text" {
        return policy.allow_pasted_text;
    }
    policy.allow_local_files
}

fn is_cloud_source(source: &GrSource) -> bool {
    ["cloud:", "google-drive:", "dropbox:", "box:", "sharepoint:"]
        .iter()
        .any(|prefix| source.locator.starts_with(prefix))
}

fn is_web_source(source: &GrSource) -> bool {
    source.source_type == "web"
        || source.locator.starts_with("http://")
        || source.locator.starts_with("https://")
}

pub fn domain_allowed_by_policy(locator: &str, policy: &GrSourcePolicy) -> bool {
    domain_allowed(
        locator,
        policy,
        &project_web_source_domains(&policy.project_id),
    )
}

/// True when the locator's domain is blocked by the policy. Blocked-domain
/// refusals apply regardless of the allowlist mode.
pub fn domain_blocked_by_policy(locator: &str, policy: &GrSourcePolicy) -> bool {
    domain_from_locator(locator)
        .map(|domain| domain_matches_any(&domain, &policy.blocked_domains))
        .unwrap_or(false)
}

fn domain_allowed(locator: &str, policy: &GrSourcePolicy, project_web_domains: &[String]) -> bool {
    let Some(domain) = domain_from_locator(locator) else {
        return false;
    };
    if domain_matches_any(&domain, &policy.blocked_domains) {
        return false;
    }
    match policy.web_access.as_str() {
        "off" => false,
        "any_domain" => true,
        // Mirror agent web access: approved domains are the project's
        // allowlist, the domains of its indexed web sources, plus (when
        // opted in) the global default trusted list.
        _ => {
            if domain_matches_any(&domain, &policy.allowed_domains) {
                return true;
            }
            if domain_matches_any(&domain, project_web_domains) {
                return true;
            }
            policy.include_default_trusted
                && domain_matches_any(&domain, &default_trusted_domains())
        }
    }
}

/// Domains of the project's indexed web sources. Sources the user added are
/// auto-trusted under `approved_domains`; compute this once per call site
/// rather than per source.
pub fn project_web_source_domains(project_id: &str) -> Vec<String> {
    super::gr::list_sources(project_id)
        .map(|sources| web_source_domains(&sources))
        .unwrap_or_default()
}

/// Same as `project_web_source_domains` for callers that already hold the
/// source list.
pub(crate) fn web_source_domains(sources: &[GrSource]) -> Vec<String> {
    let mut domains: Vec<String> = sources
        .iter()
        .filter(|source| is_web_source(source))
        .filter_map(|source| domain_from_locator(&source.locator))
        .collect();
    domains.sort();
    domains.dedup();
    domains
}

fn default_trusted_domains() -> Vec<String> {
    super::trusted_sources::list()
        .map(|sources| sources.into_iter().map(|source| source.domain).collect())
        .unwrap_or_default()
}

fn domain_from_locator(locator: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(locator).ok()?;
    parsed.host_str().map(normalize_domain)
}

pub(crate) fn normalize_domain_list(domains: &[String]) -> Vec<String> {
    let mut normalized: Vec<String> = domains
        .iter()
        .filter_map(|domain| {
            let trimmed = domain.trim();
            if trimmed.is_empty() {
                return None;
            }
            if let Ok(url) = reqwest::Url::parse(trimmed) {
                return url.host_str().map(normalize_domain);
            }
            let without_scheme = trimmed
                .trim_start_matches("https://")
                .trim_start_matches("http://")
                .trim_start_matches("*.")
                .trim_start_matches('.');
            let host = without_scheme
                .split('/')
                .next()
                .unwrap_or_default()
                .split(':')
                .next()
                .unwrap_or_default();
            let normalized = normalize_domain(host);
            if normalized.is_empty() {
                None
            } else {
                Some(normalized)
            }
        })
        .collect();
    normalized.sort();
    normalized.dedup();
    normalized
}

pub(crate) fn normalize_id_list(ids: &[String]) -> Vec<String> {
    let mut normalized: Vec<String> = ids
        .iter()
        .map(|id| id.trim())
        .filter(|id| !id.is_empty())
        .map(ToString::to_string)
        .collect();
    normalized.sort();
    normalized.dedup();
    normalized
}

fn normalize_domain(domain: &str) -> String {
    let normalized = domain.trim().trim_end_matches('.').to_lowercase();
    normalized
        .strip_prefix("www.")
        .unwrap_or(normalized.as_str())
        .to_string()
}

fn domain_matches_any(domain: &str, rules: &[String]) -> bool {
    let normalized = normalize_domain(domain);
    rules.iter().any(|rule| domain_matches(&normalized, rule))
}

fn domain_matches(domain: &str, rule: &str) -> bool {
    let normalized_rule = normalize_domain(rule);
    domain == normalized_rule || domain.ends_with(&format!(".{normalized_rule}"))
}
