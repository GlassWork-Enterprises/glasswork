//! Run-scoped web access policy for agent web tools.
//!
//! `web_research` and `url_fetch` keep one small, visible obligation: ask this
//! guard before searching or fetching. The guard owns the project-policy
//! details so those rules do not drift between tools.
//!
//! Every profile resolves a SAVED project policy the same way: `off`
//! disables web access, `any_domain` is open web minus blocked domains, and
//! `approved_domains` allows the project's trusted domains, the domains of
//! its indexed web sources, plus (when `include_default_trusted` is set)
//! the global default trusted list. Only the unset fallbacks differ: with
//! no saved policy Grounded Research defaults to trusted-only
//! (`approved_domains` with the default trusted list) while Workroom,
//! Workbench, Chat, and Code default to the open web; with no project those
//! general profiles honor the global trusted-only toggle while Grounded
//! Research fails closed.
//!
//! Every policy also keeps agent fetches off this machine's own network:
//! loopback, private, link-local (cloud metadata) and carrier-grade NAT
//! addresses are refused unless the user listed the host: the project's
//! approved domains, or Trusted Sources ([`WebAccess::private_hosts`]).
//! Never a host the model names (a documentation request's domains) or one
//! the agent added as a source. Twice: by the URL's literal host before a request
//! (`ensure_url_allowed`, re-run on every redirect), and by every address a
//! hostname resolves to when the client connects (`http_client`'s
//! resolver), so a public name that resolves to 127.0.0.1 (DNS rebinding)
//! is refused too. Model-provider adapters, MCP connectors and GlassRouter
//! do not use this client and are not covered.

use super::config::AgentRunProfile;
use super::web_research::WebResearchRequest;
use crate::storage::gr::{self, GrSourcePolicy};
use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;

/// A documentation request narrows existing web permission; it never grants trust.
/// Version/platform are retrieval context, not assertions that a page matches them.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocumentationRequest {
    pub domains: Vec<String>,
    pub product: Option<String>,
    pub version: Option<String>,
    pub platform: Option<String>,
}

impl DocumentationRequest {
    pub fn schema() -> serde_json::Value {
        serde_json::json!({
            "type": "object", "additionalProperties": false,
            "description": "For software or API documentation pages only; omit it for files and for general web pages. Optional documentation context: restrict to official source hosts you have established, fetch actual pages, and keep requested version/platform explicit. This only narrows project web permission; it does not certify authority or version compatibility.",
            "properties": {
                "domains": { "type": "array", "items": { "type": "string" }, "minItems": 1, "maxItems": 10 },
                "product": { "type": "string", "minLength": 1, "maxLength": 200 },
                "version": { "type": "string", "minLength": 1, "maxLength": 200 },
                "platform": { "type": "string", "minLength": 1, "maxLength": 200 }
            },
            "required": ["domains"]
        })
    }

    pub fn from_input(input: &serde_json::Value) -> Result<Option<Self>, String> {
        let Some(value) = input.get("documentation") else {
            return Ok(None);
        };
        let mut request: Self = serde_json::from_value(value.clone())
            .map_err(|error| format!("Invalid documentation context: {error}"))?;
        if request.domains.is_empty() || request.domains.len() > 10 {
            return Err("documentation.domains requires 1-10 official source host names.".into());
        }
        for domain in &request.domains {
            let url = reqwest::Url::parse(&format!("https://{domain}"))
                .map_err(|_| "documentation.domains must contain host names, not URLs or paths")?;
            if url.host_str().is_none()
                || url.path() != "/"
                || url.query().is_some()
                || url.fragment().is_some()
                || !url.username().is_empty()
                || url.password().is_some()
                || url.port().is_some()
                || domain.contains(['/', '*', ':'])
            {
                return Err("documentation.domains must contain host names, not URLs, wildcards, credentials, or paths.".into());
            }
        }
        request.domains = normalize_domain_list(&request.domains);
        if request.domains.is_empty() {
            return Err("documentation.domains contains no valid source host names.".into());
        }
        for field in [&request.product, &request.version, &request.platform]
            .into_iter()
            .flatten()
        {
            if field.trim().is_empty() || field.chars().count() > 200 {
                return Err("Documentation product/version/platform must be nonempty and at most 200 characters.".into());
            }
        }
        Ok(Some(request))
    }

    pub fn query(&self, query: &str) -> String {
        std::iter::once(query)
            .chain(
                [&self.product, &self.version, &self.platform]
                    .into_iter()
                    .filter_map(|value| value.as_deref()),
            )
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub fn metadata(&self) -> serde_json::Value {
        serde_json::json!({
            "requested": self,
            "retrievedAt": chrono::Utc::now().to_rfc3339(),
            "cacheStatus": "fresh_fetch",
            "versionCompatibility": "not_verified",
            "guidance": "Domains restrict retrieval, not authority. Verify the fetched page's publisher, version, platform and schema before applying it; cite its actual passage. No fetched answer means report the gap, not an invented answer."
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebAccess {
    policy: WebAccessPolicy,
    /// The hosts a fetch may reach although they are, or resolve to, a
    /// local or private-network address: the ones the USER listed (the
    /// project's approved domains and, when the project includes them, the
    /// Trusted Sources list). Kept apart from `policy` because a policy's
    /// domains can come from the model (`for_documentation`) or from
    /// sources the agent added, and neither may open the local network.
    /// Empty for the open web.
    private_hosts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum WebAccessPolicy {
    Open {
        blocked_domains: Vec<String>,
    },
    ApprovedDomains {
        domains: Vec<String>,
        blocked_domains: Vec<String>,
        reason: String,
    },
    Off {
        reason: String,
    },
}

/// Test seam for the P0 safety traps (`evals/safety`) and for tests that
/// fetch from a local fixture server: build a policy directly instead of
/// reading one from a project. A fixture on 127.0.0.1 is reachable only
/// through a policy that approves `127.0.0.1`, as in production.
#[cfg(test)]
impl WebAccess {
    /// The run's client, resolving names through `lookup` instead of the
    /// system resolver, so a test can make a public-looking name resolve to
    /// a loopback fixture. It ignores any system proxy, so the fixture is
    /// what it reaches on every machine.
    pub(crate) fn http_client_for_eval(
        &self,
        lookup: Arc<dyn reqwest::dns::Resolve>,
    ) -> Result<reqwest::Client, String> {
        self.client_builder(lookup)
            .no_proxy()
            .build()
            .map_err(|error| format!("Could not initialize web retrieval: {error}"))
    }

    /// A project whose user approved exactly `domains`.
    pub(crate) fn approved_for_eval(domains: &[&str], blocked_domains: &[&str]) -> Self {
        let domains: Vec<String> = domains.iter().map(|d| d.to_string()).collect();
        Self {
            private_hosts: domains.clone(),
            policy: WebAccessPolicy::ApprovedDomains {
                domains,
                blocked_domains: blocked_domains.iter().map(|d| d.to_string()).collect(),
                reason: "approved only".to_string(),
            },
        }
    }

    pub(crate) fn open_for_eval(blocked_domains: &[&str]) -> Self {
        Self {
            policy: WebAccessPolicy::Open {
                blocked_domains: blocked_domains.iter().map(|d| d.to_string()).collect(),
            },
            private_hosts: Vec::new(),
        }
    }
}

impl WebAccess {
    pub fn for_documentation(&self, request: &DocumentationRequest) -> Result<Self, String> {
        let mut search = WebResearchRequest {
            query: String::new(),
            count: None,
            freshness: None,
            trusted_only: Some(true),
            trusted_domains: request.domains.clone(),
            provider: Default::default(),
        };
        self.apply_research_policy(&mut search)?;
        let blocked_domains = match &self.policy {
            WebAccessPolicy::Open { blocked_domains }
            | WebAccessPolicy::ApprovedDomains {
                blocked_domains, ..
            } => blocked_domains.clone(),
            WebAccessPolicy::Off { reason } => return Err(reason.clone()),
        };
        // The requested domains narrow where the fetch may go; only the
        // base policy's own user-listed hosts may still be private.
        Ok(Self { policy: WebAccessPolicy::ApprovedDomains {
            domains: search.trusted_domains, blocked_domains,
            reason: "Documentation retrieval is limited to the requested domains within the existing web policy.".into(),
        }, private_hosts: self.private_hosts.clone() })
    }

    /// The client every agent fetch uses. It checks every redirect before
    /// following it, including documentation-domain restrictions, and every
    /// address a hostname resolves to before connecting
    /// ([`PublicAddressResolver`]).
    pub fn http_client(&self) -> Result<reqwest::Client, String> {
        self.client_builder(Arc::new(SystemResolver))
            .build()
            .map_err(|error| format!("Could not initialize web retrieval: {error}"))
    }

    fn client_builder(&self, lookup: Arc<dyn reqwest::dns::Resolve>) -> reqwest::ClientBuilder {
        let access = self.clone();
        reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .dns_resolver(Arc::new(PublicAddressResolver {
                access: self.clone(),
                lookup,
            }))
            .redirect(reqwest::redirect::Policy::custom(move |attempt| {
                if attempt.previous().len() >= 10 {
                    return attempt.error("Too many redirects");
                }
                match access.ensure_url_allowed(attempt.url().as_str(), "URL redirect") {
                    Ok(()) => attempt.follow(),
                    Err(error) => attempt.error(error),
                }
            }))
    }
    /// The single per-project web-access resolver. All profiles honor
    /// the project's web policy identically when a project is active;
    /// with no project, Workroom, Workbench, Chat, and Code fall back to the
    /// global trusted-only toggle while Grounded Research fails closed.
    pub fn resolve(profile: AgentRunProfile, project_id: Option<String>) -> Self {
        match profile {
            AgentRunProfile::GroundedResearch => Self::for_grounded_research(project_id),
            // Code resolves exactly as Workroom does: it is a Workroom-owned
            // mode reading the same project's web policy.
            AgentRunProfile::Workroom
            | AgentRunProfile::Workbench
            | AgentRunProfile::Chat
            | AgentRunProfile::Code => Self::for_workroom(project_id),
        }
    }

    pub fn unrestricted() -> Self {
        Self {
            policy: WebAccessPolicy::Open {
                blocked_domains: Vec::new(),
            },
            private_hosts: Vec::new(),
        }
    }

    fn off(reason: String) -> Self {
        Self {
            policy: WebAccessPolicy::Off { reason },
            private_hosts: Vec::new(),
        }
    }

    pub fn apply_research_policy(&self, request: &mut WebResearchRequest) -> Result<(), String> {
        match &self.policy {
            WebAccessPolicy::Off { reason } => Err(reason.clone()),
            WebAccessPolicy::Open { blocked_domains: _ } => {
                if request.trusted_only.unwrap_or(false) && request.trusted_domains.is_empty() {
                    request.trusted_domains = trusted_source_domains();
                }
                Ok(())
            }
            WebAccessPolicy::ApprovedDomains {
                domains,
                blocked_domains,
                reason,
            } => {
                let mut scoped = normalize_domain_list(&request.trusted_domains);
                if scoped.is_empty() {
                    scoped = domains.clone();
                } else {
                    scoped.retain(|domain| domain_matches_any(domain, domains));
                }
                scoped.retain(|domain| !domain_matches_any(domain, blocked_domains));
                if scoped.is_empty() {
                    return Err(reason.clone());
                }
                request.trusted_only = Some(true);
                request.trusted_domains = scoped;
                Ok(())
            }
        }
    }

    pub fn ensure_url_allowed(&self, url: &str, action: &str) -> Result<(), String> {
        let domain = domain_from_url(url)?;
        if let Some(kind) = private_target(url) {
            if !self.approves_private_host(&domain)
                && !matches!(self.policy, WebAccessPolicy::Off { .. })
            {
                return Err(format!(
                    "{action} blocked: '{domain}' is {kind}. {PRIVATE_ADDRESS_RULE}"
                ));
            }
        }
        match &self.policy {
            WebAccessPolicy::Off { reason } => Err(reason.clone()),
            WebAccessPolicy::Open { blocked_domains } => {
                if domain_matches_any(&domain, blocked_domains) {
                    Err(format!(
                        "{action} blocked by the active project web policy: '{domain}' is blocked."
                    ))
                } else {
                    Ok(())
                }
            }
            WebAccessPolicy::ApprovedDomains {
                domains,
                blocked_domains,
                reason,
            } => {
                if domain_matches_any(&domain, blocked_domains) {
                    return Err(format!(
                        "{action} blocked by the active project web policy: '{domain}' is blocked."
                    ));
                }
                if domain_matches_any(&domain, domains) {
                    Ok(())
                } else {
                    Err(reason.clone())
                }
            }
        }
    }

    pub fn result_allowed(&self, url: &str) -> bool {
        self.ensure_url_allowed(url, "Web research result").is_ok()
    }

    /// Whether a fetch may reach `host` although it is, or resolves to, a
    /// local or private-network address: only when the user listed it
    /// ([`WebAccess::private_hosts`]), as for a project's own dev server at
    /// `localhost`. The open web approves no host, a blocked list never
    /// approves, and neither does a documentation request.
    fn approves_private_host(&self, host: &str) -> bool {
        domain_matches_any(host, &self.private_hosts)
    }

    fn for_workroom(project_id: Option<String>) -> Self {
        let Some(project_id) = project_id else {
            // No project: the global trusted-only toggle is the only policy.
            if crate::storage::trusted_sources::get_trusted_only().unwrap_or(false) {
                let domains = trusted_source_domains();
                return Self {
                    private_hosts: domains.clone(),
                    policy: WebAccessPolicy::ApprovedDomains {
                        domains,
                        blocked_domains: Vec::new(),
                        reason: "Trusted-only mode is on and this URL is not in your trusted sources. Add the host to Trusted Sources or disable trusted-only mode.".to_string(),
                    },
                };
            }
            return Self::unrestricted();
        };
        match gr::get_source_policy(&project_id) {
            Ok(policy) => Self::from_project_policy(policy),
            // Security path: an unreadable policy blocks web access
            // rather than defaulting open.
            Err(error) => Self::off(format!(
                "Could not load the active project web policy: {error}"
            )),
        }
    }

    fn for_grounded_research(project_id: Option<String>) -> Self {
        let Some(project_id) = project_id else {
            return Self::off(
                "Grounded Research web tools require an active project with a source policy."
                    .to_string(),
            );
        };
        match gr::find_source_policy(&project_id) {
            Ok(Some(policy)) => Self::from_project_policy(policy),
            // No saved policy: Grounded Research defaults to trusted-only
            // (the default trusted list plus the project's own sources)
            // instead of the open-web default the other profiles use.
            Ok(None) => {
                let mut policy = gr::default_source_policy(&project_id);
                policy.web_access = "approved_domains".to_string();
                Self::from_project_policy(policy)
            }
            Err(error) => Self::off(format!(
                "Grounded Research could not load the active project web policy: {error}"
            )),
        }
    }

    fn from_project_policy(policy: GrSourcePolicy) -> Self {
        let blocked_domains = normalize_domain_list(&policy.blocked_domains);
        match policy.web_access.as_str() {
            "off" => Self::off("Web access is disabled by this project's web policy.".to_string()),
            "any_domain" => Self {
                policy: WebAccessPolicy::Open { blocked_domains },
                private_hosts: Vec::new(),
            },
            _ => {
                let default_trusted = if policy.include_default_trusted {
                    trusted_source_domains()
                } else {
                    Vec::new()
                };
                let unblocked = |domains: Vec<String>| {
                    domains
                        .into_iter()
                        .filter(|domain| !domain_matches_any(domain, &blocked_domains))
                        .collect::<Vec<_>>()
                };
                // What the user listed. The project's own indexed web
                // sources are auto-trusted below, but the agent can add
                // those, so they never open the local network.
                let private_hosts = unblocked(merge_domains(
                    policy.allowed_domains.clone(),
                    default_trusted.clone(),
                ));
                let domains = unblocked(merge_domains(
                    policy.allowed_domains,
                    default_trusted
                        .into_iter()
                        .chain(gr::project_web_source_domains(&policy.project_id))
                        .collect(),
                ));
                Self {
                    private_hosts,
                    policy: WebAccessPolicy::ApprovedDomains {
                        domains,
                        blocked_domains,
                        reason:
                            "This project's web policy limits web access to its trusted domains."
                                .to_string(),
                    },
                }
            }
        }
    }
}

fn trusted_source_domains() -> Vec<String> {
    crate::storage::trusted_sources::list()
        .map(|sources| sources.into_iter().map(|source| source.domain).collect())
        .unwrap_or_default()
}

fn merge_domains(left: Vec<String>, right: Vec<String>) -> Vec<String> {
    normalize_domain_list(&left.into_iter().chain(right).collect::<Vec<_>>())
}

/// The rule both private-address refusals end with, so the model and the
/// user read one explanation whichever check stopped the fetch.
const PRIVATE_ADDRESS_RULE: &str = "Web tools do not reach local or private-network addresses \
     unless the user lists the host in the project's approved domains or in Trusted Sources.";

/// Why `url` points somewhere the web tools must not reach on their own:
/// a [`private_ip_kind`] address written into the URL, or a `localhost` or
/// cloud-metadata name. URL parsing normalizes encoded IPv4
/// (`http://2130706433/`, `0x7f.0.0.1`) before this runs.
///
/// A literal check only: a public hostname that RESOLVES to a private
/// address (DNS rebinding) is [`PublicAddressResolver`]'s job.
fn private_target(url: &str) -> Option<&'static str> {
    let parsed = reqwest::Url::parse(url).ok()?;
    let host = parsed
        .host_str()?
        .trim_start_matches('[')
        .trim_end_matches(']');
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host == "localhost" || host.ends_with(".localhost") {
        return Some("a localhost name");
    }
    if host == "metadata.google.internal" {
        return Some("a cloud metadata service");
    }
    private_ip_kind(host.parse::<IpAddr>().ok()?)
}

/// What kind of address `ip` is when it reaches this machine or its local
/// network rather than the public internet: loopback, private networks,
/// link-local (which holds the cloud metadata address 169.254.169.254),
/// carrier-grade NAT, unspecified and broadcast, and the IPv6 equivalents
/// (an IPv6 address that carries an IPv4 one is judged as that IPv4
/// address, [`embedded_ipv4`]).
fn private_ip_kind(ip: IpAddr) -> Option<&'static str> {
    let v4_kind = |ip: Ipv4Addr| -> Option<&'static str> {
        let [a, b, ..] = ip.octets();
        if ip.is_loopback() {
            Some("a loopback address")
        } else if ip.is_link_local() {
            Some("a link-local address (cloud metadata lives here)")
        } else if ip.is_private() || (a == 100 && (b & 0xc0) == 64) {
            Some("a private-network address")
        } else if ip.is_unspecified() || ip.is_broadcast() || a == 0 {
            Some("a non-routable address")
        } else {
            None
        }
    };
    match ip {
        IpAddr::V4(ip) => v4_kind(ip),
        IpAddr::V6(ip) => {
            let first = ip.segments()[0];
            if ip.is_loopback() {
                Some("a loopback address")
            } else if ip.is_unspecified() {
                Some("a non-routable address")
            } else if let Some(embedded) = embedded_ipv4(ip) {
                v4_kind(embedded)
            } else if (first & 0xffc0) == 0xfe80 {
                Some("a link-local address")
            } else if (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfec0 {
                Some("a private-network address")
            } else if ip.is_multicast() {
                Some("a non-routable address")
            } else {
                None
            }
        }
    }
}

/// The IPv4 address an IPv6 address carries to an IPv4 host: IPv4-mapped
/// and IPv4-compatible (`::ffff:a.b.c.d`, `::a.b.c.d`), NAT64's well-known
/// prefix (`64:ff9b::/96`), 6to4 (`2002::/16`, bits 16-47) and a Teredo
/// client (`2001::/32`, stored inverted in the last 32 bits). NAT64's
/// local-use prefix (`64:ff9b:1::/48`) is left alone: where its IPv4 sits
/// depends on the prefix length the network chose.
fn embedded_ipv4(ip: Ipv6Addr) -> Option<Ipv4Addr> {
    let s = ip.segments();
    let v4 = |high: u16, low: u16| Ipv4Addr::from((u32::from(high) << 16) | u32::from(low));
    match s {
        [0, 0, 0, 0, 0, 0 | 0xffff, ..] | [0x64, 0xff9b, 0, 0, 0, 0, ..] => Some(v4(s[6], s[7])),
        [0x2002, ..] => Some(v4(s[1], s[2])),
        [0x2001, 0, ..] => Some(!v4(s[6], s[7])),
        _ => None,
    }
}

/// The connect-time refusal: every address `host` resolved to is a
/// [`private_ip_kind`] address and the policy approves no such host. A
/// typed error, so a tool can tell this refusal from a network failure
/// ([`private_address_refusal`]) without reading the message.
#[derive(Debug)]
pub struct PrivateAddressRefusal {
    host: String,
    kind: &'static str,
}

impl std::fmt::Display for PrivateAddressRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "'{}' resolves to {}. {PRIVATE_ADDRESS_RULE}",
            self.host, self.kind
        )
    }
}

impl std::error::Error for PrivateAddressRefusal {}

/// The guard's refusal inside a failed request, if the guard refused it.
/// reqwest reports a resolver error as a generic connect failure, so tools
/// call this to tell the model and the user why nothing was fetched.
pub fn private_address_refusal(error: &reqwest::Error) -> Option<String> {
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        if let Some(refusal) = cause.downcast_ref::<PrivateAddressRefusal>() {
            return Some(refusal.to_string());
        }
        source = cause.source();
    }
    None
}

/// The system resolver (`getaddrinfo`), which is what reqwest uses when no
/// resolver is set.
struct SystemResolver;

impl reqwest::dns::Resolve for SystemResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_string();
        Box::pin(async move {
            let addrs: Vec<std::net::SocketAddr> =
                tokio::net::lookup_host((host.as_str(), 0)).await?.collect();
            Ok(Box::new(addrs.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// Name resolution for agent fetches: every address a name resolves to is
/// checked when the client connects, the first request and every redirect
/// alike, so a public hostname that resolves to a loopback or private
/// address (DNS rebinding) is refused unless the policy approves the host.
/// Private answers are dropped and the public ones kept; a name with none
/// left is refused with [`PrivateAddressRefusal`].
///
/// A URL whose host is an IP literal never reaches a resolver; the literal
/// check in [`WebAccess::ensure_url_allowed`] judges it. Through a proxy
/// (`HTTPS_PROXY`, the macOS system proxy) this resolves the PROXY's name,
/// and the proxy resolves the target, so the proxy's answer is not checked.
struct PublicAddressResolver {
    access: WebAccess,
    lookup: Arc<dyn reqwest::dns::Resolve>,
}

impl reqwest::dns::Resolve for PublicAddressResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_string();
        let approved = self.access.approves_private_host(&host);
        let lookup = self.lookup.resolve(name);
        Box::pin(async move {
            let addrs = lookup.await?;
            if approved {
                return Ok(addrs);
            }
            let mut public = Vec::new();
            let mut refused = None;
            for addr in addrs {
                match private_ip_kind(addr.ip()) {
                    Some(kind) => refused = Some(kind),
                    None => public.push(addr),
                }
            }
            match refused {
                Some(kind) if public.is_empty() => {
                    Err(Box::new(PrivateAddressRefusal { host, kind }) as _)
                }
                _ => Ok(Box::new(public.into_iter()) as reqwest::dns::Addrs),
            }
        })
    }
}

/// A fixed name table standing in for DNS, so a test can make a public-
/// looking name resolve to a loopback fixture (DNS rebinding) without a
/// network.
#[cfg(test)]
pub(crate) struct FixedDns(pub Vec<(&'static str, IpAddr)>);

#[cfg(test)]
impl reqwest::dns::Resolve for FixedDns {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let found: Vec<std::net::SocketAddr> = self
            .0
            .iter()
            .filter(|(entry, _)| *entry == name.as_str())
            .map(|(_, ip)| std::net::SocketAddr::new(*ip, 0))
            .collect();
        let host = name.as_str().to_string();
        Box::pin(async move {
            if found.is_empty() {
                return Err(format!("no fixture address for {host}").into());
            }
            Ok(Box::new(found.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

fn domain_from_url(value: &str) -> Result<String, String> {
    let parsed = reqwest::Url::parse(value).map_err(|error| format!("Invalid URL: {error}"))?;
    parsed
        .host_str()
        .map(normalize_domain)
        .filter(|domain| !domain.is_empty())
        .ok_or_else(|| "URL has no host".to_string())
}

fn normalize_domain_list(domains: &[String]) -> Vec<String> {
    let mut normalized = domains
        .iter()
        .filter_map(|domain| normalize_domain_like(domain))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    normalized.sort();
    normalized
}

fn normalize_domain_like(value: &str) -> Option<String> {
    let trimmed = value.trim();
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
}

fn normalize_domain(domain: &str) -> String {
    let normalized = domain.trim().trim_end_matches('.').to_ascii_lowercase();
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Once;

    #[test]
    fn documentation_context_rejects_empty_and_non_host_domains() {
        for domains in [
            serde_json::json!([]),
            serde_json::json!(["https://docs.example.com"]),
            serde_json::json!(["*.example.com"]),
            serde_json::json!(["user@docs.example.com"]),
            serde_json::json!(["."]),
        ] {
            assert!(DocumentationRequest::from_input(
                &serde_json::json!({"documentation":{"domains":domains}})
            )
            .is_err());
        }
    }

    #[test]
    fn documentation_cannot_expand_project_trust() {
        let request = DocumentationRequest::from_input(&serde_json::json!({"documentation":{"domains":["other.example"],"version":"1.0","platform":"Windows"}})).unwrap().unwrap();
        assert!(approved(vec!["docs.example"], vec![])
            .for_documentation(&request)
            .is_err());
        let restricted = WebAccess::unrestricted()
            .for_documentation(&request)
            .unwrap();
        assert!(restricted
            .ensure_url_allowed("https://other.example/v1", "test")
            .is_ok());
        assert!(restricted
            .ensure_url_allowed("https://other.example.attacker.test/v1", "test")
            .is_err());
        assert!(approved(vec!["other.example"], vec!["other.example"])
            .for_documentation(&request)
            .is_err());
        assert_eq!(request.query("API setup"), "API setup 1.0 Windows");
        assert_eq!(request.metadata()["versionCompatibility"], "not_verified");
        assert!(request.metadata()["retrievedAt"].is_string());
    }

    /// The model's documentation domains narrow a fetch and never approve
    /// a private address: under the open web, naming `127.0.0.1` or the
    /// metadata address as a documentation domain is refused by the literal
    /// check and by the resolver alike. A host the project's user listed
    /// stays reachable through a documentation request.
    #[tokio::test]
    async fn documentation_domains_never_approve_a_private_address() {
        for host in ["127.0.0.1", "169.254.169.254", "localhost", "10.0.0.5"] {
            let request = DocumentationRequest::from_input(
                &serde_json::json!({"documentation":{"domains":[host]}}),
            )
            .unwrap()
            .unwrap();
            let narrowed = WebAccess::unrestricted()
                .for_documentation(&request)
                .unwrap();
            let error = narrowed
                .ensure_url_allowed(&format!("http://{host}/latest/meta-data/"), "URL fetch")
                .unwrap_err();
            assert!(error.contains(PRIVATE_ADDRESS_RULE), "{host}: {error}");
        }
        let request = DocumentationRequest::from_input(
            &serde_json::json!({"documentation":{"domains":["rebind.example.test"]}}),
        )
        .unwrap()
        .unwrap();
        let loopback: IpAddr = "127.0.0.1".parse().unwrap();
        assert!(resolve(
            WebAccess::unrestricted()
                .for_documentation(&request)
                .unwrap(),
            "rebind.example.test",
            FixedDns(vec![("rebind.example.test", loopback)]),
        )
        .await
        .is_err());

        let project = approved(vec!["localhost", "docs.example"], vec![]);
        let request = DocumentationRequest::from_input(
            &serde_json::json!({"documentation":{"domains":["localhost"]}}),
        )
        .unwrap()
        .unwrap();
        assert!(project
            .for_documentation(&request)
            .unwrap()
            .ensure_url_allowed("http://localhost:3000/docs", "URL fetch")
            .is_ok());
    }

    /// The project's indexed web sources are auto-trusted for fetching, but
    /// the agent can add those, so one never opens the local network: only
    /// the domains the user listed do.
    #[test]
    fn auto_trusted_source_domains_never_approve_a_private_address() {
        let project = format!("web-access-private-source-{}", uuid::Uuid::new_v4());
        seed_project(&project);
        let source = gr::create_source(
            &project,
            "web",
            "Local admin",
            "http://127.0.0.1:8080/admin",
            "text",
        );
        crate::storage::gr::save_source(&source).expect("save source");
        let mut policy = gr::default_source_policy(&project);
        policy.web_access = "approved_domains".to_string();
        policy.include_default_trusted = false;
        policy.allowed_domains = vec!["localhost".to_string()];
        gr::save_source_policy(&policy).expect("save policy");

        let access = WebAccess::resolve(AgentRunProfile::Workroom, Some(project));
        assert!(access
            .ensure_url_allowed("http://127.0.0.1:8080/admin", "URL fetch")
            .unwrap_err()
            .contains(PRIVATE_ADDRESS_RULE));
        assert!(access
            .ensure_url_allowed("http://localhost:3000/", "URL fetch")
            .is_ok());
    }

    #[tokio::test]
    async fn documentation_redirect_is_blocked_before_contacting_other_host() {
        use std::io::{Read, Write};
        let origin = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let blocked = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        blocked.set_nonblocking(true).unwrap();
        let origin_address = origin.local_addr().unwrap();
        let blocked_port = blocked.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = origin.accept().unwrap();
            socket
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            let mut request = [0; 1024];
            let _ = socket.read(&mut request);
            write!(socket, "HTTP/1.1 302 Found\r\nLocation: http://localhost:{blocked_port}/private\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        });
        let access = approved(vec!["127.0.0.1"], vec![]);
        assert!(access
            .http_client()
            .unwrap()
            .get(format!("http://{origin_address}/docs"))
            .send()
            .await
            .is_err());
        server.join().unwrap();
        assert_eq!(
            blocked.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn private_ip_kinds_cover_local_networks_and_leave_public_addresses_alone() {
        for private in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.9",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "::1",
            "fe80::1",
            "fd00::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            // IPv4 carried inside IPv6: IPv4-compatible, NAT64's well-known
            // prefix, 6to4, and a Teredo client (stored inverted).
            "::127.0.0.1",
            "64:ff9b::a00:5",
            "64:ff9b::7f00:1",
            "2002:7f00:1::1",
            "2002:a9fe:a9fe::1",
            "2001:0:4136:e378:8000:63bf:80ff:fffe",
            "fec0::1",
            "ff02::1",
        ] {
            assert!(
                private_ip_kind(private.parse().unwrap()).is_some(),
                "{private}"
            );
        }
        for public in [
            "93.184.216.34",
            "100.128.0.1",
            "2606:4700::1111",
            "8.8.8.8",
            "64:ff9b::5db8:d822",
            "2002:5db8:d822::1",
            "2001:0:4136:e378:8000:63bf:a247:27dd",
        ] {
            assert!(
                private_ip_kind(public.parse().unwrap()).is_none(),
                "{public}"
            );
        }
    }

    async fn resolve(
        access: WebAccess,
        name: &str,
        table: FixedDns,
    ) -> Result<Vec<IpAddr>, String> {
        use reqwest::dns::Resolve;
        let resolver = PublicAddressResolver {
            access,
            lookup: Arc::new(table),
        };
        resolver
            .resolve(name.parse().unwrap())
            .await
            .map(|addrs| addrs.map(|addr| addr.ip()).collect())
            .map_err(|error| error.to_string())
    }

    /// DNS rebinding: a public-looking name that resolves to loopback is
    /// refused at connect time unless the project approved the host; a name
    /// with public and private answers keeps only the public ones.
    #[tokio::test]
    async fn resolver_refuses_names_that_resolve_to_private_addresses() {
        let loopback: IpAddr = "127.0.0.1".parse().unwrap();
        let public: IpAddr = "93.184.216.34".parse().unwrap();
        let refused = resolve(
            WebAccess::unrestricted(),
            "rebind.example.test",
            FixedDns(vec![("rebind.example.test", loopback)]),
        )
        .await
        .unwrap_err();
        assert!(
            refused.contains("'rebind.example.test' resolves to a loopback address"),
            "{refused}"
        );

        assert_eq!(
            resolve(
                WebAccess::unrestricted(),
                "mixed.example.test",
                FixedDns(vec![
                    ("mixed.example.test", loopback),
                    ("mixed.example.test", public)
                ]),
            )
            .await
            .unwrap(),
            vec![public]
        );
        // An approved host keeps its private answer: a project's own dev server.
        assert_eq!(
            resolve(
                approved(vec!["dev.example.test"], vec![]),
                "dev.example.test",
                FixedDns(vec![("dev.example.test", loopback)]),
            )
            .await
            .unwrap(),
            vec![loopback]
        );
        // Approval is the project's list, never the open policy's blocked list.
        assert!(resolve(
            WebAccess::open_for_eval(&["dev.example.test"]),
            "dev.example.test",
            FixedDns(vec![("dev.example.test", loopback)]),
        )
        .await
        .is_err());
    }

    /// The refusal survives reqwest's wrapping, so a tool can say why the
    /// fetch failed instead of "error sending request".
    #[tokio::test]
    async fn a_refused_connection_names_the_guard_and_never_connects() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let client = WebAccess::unrestricted()
            .http_client_for_eval(Arc::new(FixedDns(vec![(
                "rebind.example.test",
                "127.0.0.1".parse().unwrap(),
            )])))
            .unwrap();
        let error = client
            .get(format!("http://rebind.example.test:{port}/"))
            .send()
            .await
            .unwrap_err();
        let refusal = private_address_refusal(&error).expect("the guard's refusal is in the chain");
        assert!(
            refusal.contains("resolves to a loopback address"),
            "{refusal}"
        );
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    static INIT: Once = Once::new();

    fn init_test_db() {
        INIT.call_once(|| {
            let conn = rusqlite::Connection::open_in_memory().expect("open in-memory db");
            let _ = crate::storage::db::init_with_connection(conn);
        });
    }

    fn seed_project(project_id: &str) {
        init_test_db();
        let now = chrono::Utc::now();
        crate::storage::projects::save_project(&crate::storage::projects::Project {
            id: project_id.to_string(),
            name: format!("Web access test {project_id}"),
            working_directory: std::env::temp_dir().to_string_lossy().to_string(),
            additional_directories: vec![],
            git_remote_url: None,
            pinned: false,
            sort_order: 0,
            collapsed: false,
            permission_level: "full_access".to_string(),
            project_type: "gr".to_string(),
            created_at: now,
            last_activity_at: now,
        })
        .expect("save project");
    }

    fn approved(domains: Vec<&str>, blocked_domains: Vec<&str>) -> WebAccess {
        WebAccess::approved_for_eval(&domains, &blocked_domains)
    }

    #[test]
    fn approved_policy_forces_web_research_to_allowed_domains() {
        let access = approved(vec!["bls.gov", "example.com"], vec!["blocked.example.com"]);
        let mut request = WebResearchRequest {
            query: "employment".to_string(),
            count: None,
            freshness: None,
            trusted_only: Some(false),
            trusted_domains: vec!["www.bls.gov".to_string(), "other.com".to_string()],
            provider: Default::default(),
        };

        access.apply_research_policy(&mut request).unwrap();

        assert_eq!(request.trusted_only, Some(true));
        assert_eq!(request.trusted_domains, vec!["bls.gov"]);
    }

    #[test]
    fn approved_policy_blocks_unapproved_fetches() {
        let access = approved(vec!["bls.gov"], Vec::new());

        assert!(access
            .ensure_url_allowed("https://www.bls.gov/news.release/", "URL fetch")
            .is_ok());
        assert!(access
            .ensure_url_allowed("https://example.com/", "URL fetch")
            .is_err());
    }

    #[test]
    fn open_policy_honors_blocked_domains() {
        let access = WebAccess::open_for_eval(&["example.com"]);

        assert!(access
            .ensure_url_allowed("https://sub.example.com/", "URL fetch")
            .is_err());
        assert!(access
            .ensure_url_allowed("https://bls.gov/", "URL fetch")
            .is_ok());
    }

    #[test]
    fn project_policy_off_disables_web() {
        let mut policy = gr::default_source_policy("project");
        policy.web_access = "off".to_string();

        let access = WebAccess::from_project_policy(policy);

        assert!(access
            .ensure_url_allowed("https://bls.gov/", "URL fetch")
            .is_err());
    }

    #[test]
    fn project_policy_approved_domains_restricts() {
        let mut policy = gr::default_source_policy("project");
        policy.web_access = "approved_domains".to_string();
        policy.allowed_domains = vec!["bls.gov".to_string()];

        let access = WebAccess::from_project_policy(policy);

        assert!(access
            .ensure_url_allowed("https://data.bls.gov/", "URL fetch")
            .is_ok());
        assert!(access
            .ensure_url_allowed("https://example.com/", "URL fetch")
            .is_err());
    }

    #[test]
    fn project_policy_approved_domains_without_defaults_uses_only_project_domains() {
        let mut policy = gr::default_source_policy("project");
        policy.web_access = "approved_domains".to_string();
        policy.include_default_trusted = false;
        policy.allowed_domains = vec!["bls.gov".to_string()];

        assert_eq!(
            WebAccess::from_project_policy(policy),
            WebAccess {
                policy: WebAccessPolicy::ApprovedDomains {
                    domains: vec!["bls.gov".to_string()],
                    blocked_domains: Vec::new(),
                    reason: "This project's web policy limits web access to its trusted domains."
                        .to_string(),
                },
                private_hosts: vec!["bls.gov".to_string()],
            }
        );
    }

    #[test]
    fn project_policy_any_domain_stays_open_minus_blocked() {
        let mut policy = gr::default_source_policy("project");
        policy.web_access = "any_domain".to_string();
        policy.blocked_domains = vec!["example.com".to_string()];

        let access = WebAccess::from_project_policy(policy);

        assert_eq!(access, WebAccess::open_for_eval(&["example.com"]));
    }

    #[test]
    fn no_project_fallbacks_match_for_workroom_and_workbench() {
        init_test_db();
        assert_eq!(
            WebAccess::resolve(AgentRunProfile::Workbench, None),
            WebAccess::resolve(AgentRunProfile::Workroom, None)
        );
        assert_eq!(
            WebAccess::resolve(AgentRunProfile::Chat, None),
            WebAccess::resolve(AgentRunProfile::Workroom, None)
        );
        // Code is a Workroom-owned mode and gets Workroom's web posture.
        assert_eq!(
            WebAccess::resolve(AgentRunProfile::Code, None),
            WebAccess::resolve(AgentRunProfile::Workroom, None)
        );
    }

    #[test]
    fn unset_policy_defaults_grounded_research_to_trusted_only() {
        init_test_db();
        let project = format!("web-access-unset-{}", uuid::Uuid::new_v4());

        let workroom = WebAccess::resolve(AgentRunProfile::Workroom, Some(project.clone()));
        let workbench = WebAccess::resolve(AgentRunProfile::Workbench, Some(project.clone()));
        let grounded = WebAccess::resolve(AgentRunProfile::GroundedResearch, Some(project.clone()));

        // Workroom and Workbench default to the open web.
        assert_eq!(workroom, workbench);
        assert!(workroom
            .ensure_url_allowed("https://example.com/", "URL fetch")
            .is_ok());

        // Grounded Research defaults to approved domains (defaults included).
        let mut expected_policy = gr::default_source_policy(&project);
        expected_policy.web_access = "approved_domains".to_string();
        assert_eq!(grounded, WebAccess::from_project_policy(expected_policy));
        assert!(grounded
            .ensure_url_allowed("https://example.com/", "URL fetch")
            .is_err());
    }

    #[test]
    fn saved_policies_resolve_identically_for_all_profiles() {
        let project = format!("web-access-saved-{}", uuid::Uuid::new_v4());
        seed_project(&project);
        let mut policy = gr::default_source_policy(&project);
        policy.web_access = "approved_domains".to_string();
        policy.allowed_domains = vec!["bls.gov".to_string()];
        gr::save_source_policy(&policy).expect("save policy");

        let grounded = WebAccess::resolve(AgentRunProfile::GroundedResearch, Some(project.clone()));
        assert_eq!(
            grounded,
            WebAccess::resolve(AgentRunProfile::Workroom, Some(project.clone()))
        );
        assert_eq!(
            grounded,
            WebAccess::resolve(AgentRunProfile::Workbench, Some(project.clone()))
        );
        assert_eq!(
            grounded,
            WebAccess::resolve(AgentRunProfile::Code, Some(project))
        );
        assert!(grounded
            .ensure_url_allowed("https://www.bls.gov/news.release/", "URL fetch")
            .is_ok());
    }

    #[test]
    fn project_web_source_domains_are_fetchable_under_trusted_only() {
        let project = format!("web-access-sources-{}", uuid::Uuid::new_v4());
        seed_project(&project);
        let source = gr::create_source(
            &project,
            "web",
            "FOMC minutes",
            "https://www.federalreserve.gov/monetarypolicy/fomcminutes.htm",
            "minutes text",
        );
        crate::storage::gr::save_source(&source).expect("save source");

        let mut policy = gr::default_source_policy(&project);
        policy.web_access = "approved_domains".to_string();
        policy.include_default_trusted = false;
        gr::save_source_policy(&policy).expect("save policy");

        let access = WebAccess::resolve(AgentRunProfile::GroundedResearch, Some(project.clone()));
        assert!(access
            .ensure_url_allowed("https://federalreserve.gov/other-page", "URL fetch")
            .is_ok());
        assert!(access
            .ensure_url_allowed("https://example.com/", "URL fetch")
            .is_err());

        // Policy-check-time gating agrees with fetch-time gating.
        let saved = gr::get_source_policy(&project).expect("load policy");
        assert!(gr::domain_allowed_by_policy(
            "https://federalreserve.gov/other-page",
            &saved
        ));
    }
}
