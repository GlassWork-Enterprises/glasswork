use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::future::Future;
use std::time::{Duration, Instant};

const DEFAULT_COUNT: u8 = 5;
const MAX_COUNT: u8 = 10;
const MAX_SNIPPET_LEN: usize = 320;
/// A 429 without usable server timing still needs a shared quiet period.
const DEFAULT_SEARCH_COOLDOWN: Duration = Duration::from_secs(60);
static SEARCH_COOLDOWNS: once_cell::sync::Lazy<SearchCooldowns> =
    once_cell::sync::Lazy::new(SearchCooldowns::default);
/// DuckDuckGo serves a bot-challenge page (HTTP 202, no result anchors) to
/// non-browser user agents and to flagged networks; a realistic UA keeps the
/// happy path working on clean networks.
const BROWSER_USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/125.0 Safari/537.36";
const RATE_LIMIT_MESSAGE: &str = "The web search provider is rate-limiting this network, so no search results are available right now.";
const NO_RESULTS_MESSAGE: &str =
    "No web search results were available from the direct web retrieval fallback.";
/// What the model can still do without search results. It must name a tool
/// the model actually has: URL reading is `inspect` with a URL target, and
/// the legacy `url_fetch` name this hint once carried is not a registered
/// tool, so a rate-limited run was pointed at nothing it could call.
/// One string serves every profile, so every profile needs a path in it that
/// completes: Workbench searches the web but its `inspect` refuses URL
/// targets, which leaves links from the user unopenable there too. Attached
/// content is the path that works in Workbench.
const KNOWN_URL_HINT: &str = "Continue from known authoritative URLs or links in existing results using `inspect` with the URL as its target. Rate-limit cooldowns are shared across queries and runs; changing the query does not bypass them. If `inspect` refuses URLs in this profile, or you know no URL, ask the user for links or to attach the content.";
/// Disclosure: no recorded answer after a failed search said what it could
/// not verify.
const DISCLOSURE_REQUEST: &str = "If you finish without what this search was for, say in your final answer which facts web search could not verify.";
/// Query params only a sponsored link carries: DuckDuckGo's `y.js` ad
/// redirect and Brave's `/a/redirect` both describe their placement this way.
const AD_QUERY_PARAMS: [&str; 4] = ["ad_domain", "ad_provider", "click_url", "placement_id"];
/// A challenge page body is ~14 KB; a genuinely empty result page is tiny.
const CHALLENGE_BODY_THRESHOLD: usize = 1_024;
/// Error returned when a request carries no usable query. The agent loop's
/// validation circuit breaker matches this exact text, so producer and
/// consumer share the constant instead of a copied string.
pub const MISSING_QUERY_ERROR: &str = "Missing non-empty 'query' parameter";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RetrievalProvider {
    #[default]
    BrowserDefault,
}

impl RetrievalProvider {
    pub fn label(self) -> &'static str {
        match self {
            Self::BrowserDefault => "browser-default",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebResearchRequest {
    pub query: String,
    #[serde(default)]
    pub count: Option<u8>,
    #[serde(default)]
    pub freshness: Option<String>,
    #[serde(default)]
    pub trusted_only: Option<bool>,
    #[serde(default)]
    pub trusted_domains: Vec<String>,
    #[serde(default)]
    pub provider: RetrievalProvider,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebResearchResult {
    pub title: String,
    pub url: String,
    pub snippet: String,
    pub source: String,
}

pub struct WebResearchSearch {
    pub results: Vec<WebResearchResult>,
    /// Keep failed or cooling endpoints visible even when fallback succeeds.
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebResearchError {
    InvalidRequest(String),
    RetrievalFailed(String),
}

impl WebResearchError {
    pub fn user_message(&self) -> String {
        match self {
            Self::InvalidRequest(message) => message.clone(),
            Self::RetrievalFailed(message) => message.clone(),
        }
    }
}

impl WebResearchRequest {
    pub fn from_tool_input(
        input: serde_json::Value,
        stored_trusted_only: bool,
    ) -> Result<Self, WebResearchError> {
        let query = text_field(
            &input,
            &[
                "query",
                "q",
                "search",
                "searchQuery",
                "terms",
                "text",
                "keyword",
                "keywords",
            ],
        )
        .or_else(|| {
            input
                .as_str()
                .map(str::trim)
                .filter(|value| !value.is_empty())
        })
        .unwrap_or_default()
        .to_string();
        if query.is_empty() {
            return Err(WebResearchError::InvalidRequest(
                MISSING_QUERY_ERROR.to_string(),
            ));
        }

        let count = input
            .get("count")
            .or_else(|| input.get("limit"))
            .or_else(|| input.get("maxResults"))
            .and_then(|value| value.as_u64())
            .map(|value| value.clamp(1, MAX_COUNT as u64) as u8)
            .or(Some(DEFAULT_COUNT));
        let freshness = input
            .get("freshness")
            .or_else(|| input.get("recency"))
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned);
        let trusted_only = input
            .get("trustedOnly")
            .or_else(|| input.get("trusted_only"))
            .and_then(|value| value.as_bool())
            .or(Some(stored_trusted_only));
        let trusted_domains = input
            .get("trustedDomains")
            .or_else(|| input.get("trusted_domains"))
            .or_else(|| input.get("domains"))
            .and_then(|value| value.as_array())
            .map(|values| {
                values
                    .iter()
                    .filter_map(|value| value.as_str())
                    .filter_map(normalize_domain)
                    .collect()
            })
            .unwrap_or_default();

        Ok(Self {
            query,
            count,
            freshness,
            trusted_only,
            trusted_domains,
            provider: RetrievalProvider::BrowserDefault,
        })
    }
}

fn text_field<'a>(input: &'a serde_json::Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| {
        input
            .get(*key)
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
    })
}

pub async fn execute(request: WebResearchRequest) -> Result<String, WebResearchError> {
    let search = search(request.clone()).await?;
    let mut output = format_results(&request, &search.results);
    if !search.warnings.is_empty() {
        output.push_str("\nSearch endpoint warnings: ");
        output.push_str(&search.warnings.join("; "));
    }
    Ok(output)
}

pub async fn search(request: WebResearchRequest) -> Result<WebResearchSearch, WebResearchError> {
    let count = request.count.unwrap_or(DEFAULT_COUNT).clamp(1, MAX_COUNT);
    let trusted_only = request.trusted_only.unwrap_or(false);
    let trusted_domains = request
        .trusted_domains
        .iter()
        .filter_map(|domain| normalize_domain(domain))
        .collect::<Vec<_>>();
    if trusted_only && trusted_domains.is_empty() {
        return Err(WebResearchError::InvalidRequest(
            "Trusted-only web research is enabled, but no trusted domains are configured."
                .to_string(),
        ));
    }

    let query = browser_research_query(&request, &trusted_domains);
    let limit = count as usize;
    let exa_key = exa_api_key();
    let mut endpoints = Vec::with_capacity(4);
    if exa_key.is_some() {
        endpoints.push(SearchEndpoint::Exa);
    }
    endpoints.extend([
        SearchEndpoint::Brave,
        SearchEndpoint::DuckDuckGoHtml,
        SearchEndpoint::DuckDuckGoLite,
    ]);
    let attempt = collect_search_results(&endpoints, &SEARCH_COOLDOWNS, |endpoint| {
        let query = &query;
        let request = &request;
        let trusted_domains = &trusted_domains;
        let exa_key = exa_key.as_deref();
        async move {
            match endpoint {
                SearchEndpoint::Exa => match exa_key {
                    Some(key) => exa_search_attempt(key, request, trusted_domains, limit).await,
                    None => SearchAttempt::Failed("Exa search is not configured".into()),
                },
                SearchEndpoint::Brave => {
                    let url = format!(
                        "https://search.brave.com/search?q={}&source=web",
                        urlencoding::encode(query)
                    );
                    search_endpoint_attempt(url, parse_brave_results, limit).await
                }
                SearchEndpoint::DuckDuckGoHtml => {
                    let url = format!(
                        "https://html.duckduckgo.com/html/?q={}",
                        urlencoding::encode(query)
                    );
                    search_endpoint_attempt(url, parse_duckduckgo_html_results, limit).await
                }
                SearchEndpoint::DuckDuckGoLite => {
                    let url = format!(
                        "https://lite.duckduckgo.com/lite/?q={}",
                        urlencoding::encode(query)
                    );
                    search_endpoint_attempt(url, parse_duckduckgo_lite_results, limit).await
                }
            }
        }
    })
    .await;
    let mut results = attempt.results;

    if trusted_only {
        results.retain(|result| url_matches_any_domain(&result.url, &trusted_domains));
    }
    results.truncate(limit);
    if results.is_empty() {
        // Search failure stays in-band: the model gets a structured message
        // it can act on. Never escalate to another modality — the old
        // "open the user's real browser" fallback returned nothing the
        // agent could read and violated the Glass Box promise.
        let mut message = no_results_message(attempt.limited_or_challenged);
        if !attempt.warnings.is_empty() {
            message.push_str(&format!(
                " Search endpoints: {}",
                attempt.warnings.join("; ")
            ));
        }
        return Err(WebResearchError::RetrievalFailed(message));
    }
    Ok(WebResearchSearch {
        results,
        warnings: attempt.warnings,
    })
}

fn no_results_message(challenged: bool) -> String {
    let cause = if challenged {
        RATE_LIMIT_MESSAGE
    } else {
        NO_RESULTS_MESSAGE
    };
    format!("{cause} {KNOWN_URL_HINT} {DISCLOSURE_REQUEST}")
}

fn exa_api_key() -> Option<String> {
    std::env::var("EXA_API_KEY")
        .ok()
        .map(|key| key.trim().to_string())
        .filter(|key| !key.is_empty())
}

/// One Exa `/search` call (https://exa.ai/docs/reference/search). Returns
/// structured results so trusted-domain filtering and web-access policy keep
/// working exactly as with the scrape path. Trusted domains are also passed
/// provider-side via `includeDomains`; the local `retain` in `search` stays
/// the enforcement of record.
async fn exa_search_attempt(
    api_key: &str,
    request: &WebResearchRequest,
    trusted_domains: &[String],
    limit: usize,
) -> SearchAttempt {
    let mut body = serde_json::json!({
        "query": request.query.trim(),
        "numResults": limit.clamp(1, 25),
        "type": "auto",
        "contents": { "text": { "maxCharacters": 400 } },
    });
    if request.trusted_only.unwrap_or(false) && !trusted_domains.is_empty() {
        body["includeDomains"] = serde_json::json!(trusted_domains);
    }
    // The DDG path encodes freshness as an `after:` query term; Exa takes it
    // as a structured date filter instead.
    if let Some(days) = freshness_days(request.freshness.as_deref()) {
        let start = chrono::Utc::now() - chrono::Duration::days(days);
        body["startPublishedDate"] =
            serde_json::json!(start.to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
    }
    let response = match crate::utils::shared_http_client()
        .post("https://api.exa.ai/search")
        .header("x-api-key", api_key)
        .json(&body)
        .send()
        .await
    {
        Ok(response) => response,
        Err(error) => return SearchAttempt::Failed(format!("Exa search failed: {error}")),
    };
    let status = response.status().as_u16();
    if let Some(attempt) = rate_limited_response(status, response.headers()) {
        return attempt;
    }
    let payload = match response.text().await {
        Ok(payload) => payload,
        Err(error) => {
            return SearchAttempt::Failed(format!("Exa search response was unreadable: {error}"))
        }
    };
    if !(200..300).contains(&status) {
        return SearchAttempt::Failed(format!(
            "Exa search returned HTTP {status}: {}",
            truncate_snippet(&payload)
        ));
    }
    SearchAttempt::Results(exa_results_from_json(&payload, limit))
}

fn exa_results_from_json(payload: &str, limit: usize) -> Vec<WebResearchResult> {
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(payload) else {
        return Vec::new();
    };
    let Some(items) = parsed.get("results").and_then(|value| value.as_array()) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let url = item.get("url")?.as_str()?.trim().to_string();
            if !is_http_url(&url) {
                return None;
            }
            let title = item
                .get("title")
                .and_then(|value| value.as_str())
                .unwrap_or(&url)
                .trim()
                .to_string();
            let snippet = item
                .get("text")
                .and_then(|value| value.as_str())
                .map(|text| truncate_snippet(&clean_html_text(text)))
                .unwrap_or_default();
            Some(WebResearchResult {
                title,
                url,
                snippet,
                source: "exa".to_string(),
            })
        })
        .take(limit)
        .collect()
}

enum SearchAttempt {
    Results(Vec<WebResearchResult>),
    Challenged,
    RateLimited(Duration),
    Failed(String),
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum SearchEndpoint {
    Exa,
    Brave,
    DuckDuckGoHtml,
    DuckDuckGoLite,
}

impl SearchEndpoint {
    fn label(self) -> &'static str {
        match self {
            Self::Exa => "Exa search",
            Self::Brave => "Brave search",
            Self::DuckDuckGoHtml => "DuckDuckGo HTML search",
            Self::DuckDuckGoLite => "DuckDuckGo Lite search",
        }
    }
}

/// Four bounded entries, shared by every run in this host process. No lock
/// is held over network I/O. In-flight requests may finish, but a shorter
/// concurrent 429 cannot shorten an existing server-requested quiet period.
#[derive(Default)]
struct SearchCooldowns(parking_lot::Mutex<HashMap<SearchEndpoint, Instant>>);

impl SearchCooldowns {
    fn remaining(&self, endpoint: SearchEndpoint, now: Instant) -> Option<Duration> {
        self.0
            .lock()
            .get(&endpoint)?
            .checked_duration_since(now)
            .filter(|duration| !duration.is_zero())
    }

    fn extend(&self, endpoint: SearchEndpoint, now: Instant, delay: Duration) -> Duration {
        let until = now
            .checked_add(delay)
            .unwrap_or(now + DEFAULT_SEARCH_COOLDOWN);
        let mut deadlines = self.0.lock();
        let deadline = deadlines.entry(endpoint).or_insert(until);
        *deadline = (*deadline).max(until);
        deadline.saturating_duration_since(now)
    }
}

#[derive(Default)]
struct SearchCollection {
    results: Vec<WebResearchResult>,
    warnings: Vec<String>,
    limited_or_challenged: bool,
}

async fn collect_search_results<F, Fut>(
    endpoints: &[SearchEndpoint],
    cooldowns: &SearchCooldowns,
    mut attempt: F,
) -> SearchCollection
where
    F: FnMut(SearchEndpoint) -> Fut,
    Fut: Future<Output = SearchAttempt>,
{
    let mut output = SearchCollection::default();
    for &endpoint in endpoints {
        if let Some(delay) = cooldowns.remaining(endpoint, Instant::now()) {
            output.limited_or_challenged = true;
            output.warnings.push(cooldown_message(endpoint, delay));
            continue;
        }
        match attempt(endpoint).await {
            SearchAttempt::Results(results) if !results.is_empty() => {
                output.results = results;
                break;
            }
            SearchAttempt::Results(_) => output
                .warnings
                .push(format!("{}: no results", endpoint.label())),
            SearchAttempt::Challenged => {
                output.limited_or_challenged = true;
                output.warnings.push(format!(
                    "{}: blocked by a challenge or unreadable results page",
                    endpoint.label()
                ));
            }
            SearchAttempt::RateLimited(delay) => {
                output.limited_or_challenged = true;
                let delay = cooldowns.extend(endpoint, Instant::now(), delay);
                output.warnings.push(cooldown_message(endpoint, delay));
            }
            SearchAttempt::Failed(error) => output
                .warnings
                .push(format!("{}: {error}", endpoint.label())),
        }
    }
    output
}

fn cooldown_message(endpoint: SearchEndpoint, delay: Duration) -> String {
    let seconds = delay
        .as_secs()
        .saturating_add(u64::from(delay.subsec_nanos() != 0));
    format!(
        "{}: HTTP 429; requests paused for {seconds}s (cooldown shared across queries and runs)",
        endpoint.label()
    )
}

fn rate_limited_response(
    status: u16,
    headers: &reqwest::header::HeaderMap,
) -> Option<SearchAttempt> {
    (status == 429).then(|| {
        let delay = headers
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| retry_after_delay(value, chrono::Utc::now()))
            .unwrap_or(DEFAULT_SEARCH_COOLDOWN);
        SearchAttempt::RateLimited(delay)
    })
}

/// RFC 9110 Retry-After: nonnegative seconds or HTTP-date. Chrono is already
/// used here; accept the current date syntax and the two obsolete HTTP forms.
fn retry_after_delay(value: &str, now: chrono::DateTime<chrono::Utc>) -> Option<Duration> {
    use chrono::Datelike;
    let value = value.trim();
    if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) {
        return value.parse::<u64>().ok().map(Duration::from_secs);
    }
    let obsolete_date = || {
        let (weekday, rest) = value.split_once(", ")?;
        let (date, time) = rest.split_once(' ')?;
        let (day_month, year) = date.rsplit_once('-')?;
        if year.len() != 2 || !year.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let mut year = (now.year() + 50).div_euclid(100) * 100 + year.parse::<i32>().ok()?;
        // HTTP's two-digit year rule differs from Chrono's fixed pivot.
        if year > now.year() + 50 {
            year -= 100;
        }
        chrono::NaiveDateTime::parse_from_str(
            &format!("{weekday}, {day_month}-{year} {time}"),
            "%A, %d-%b-%Y %H:%M:%S GMT",
        )
        .ok()
        .map(|date| date.and_utc())
    };
    let date = chrono::DateTime::parse_from_rfc2822(value)
        .map(|date| date.with_timezone(&chrono::Utc))
        .ok()
        .or_else(obsolete_date)
        .or_else(|| {
            chrono::NaiveDateTime::parse_from_str(value, "%a %b %e %H:%M:%S %Y")
                .ok()
                .map(|date| date.and_utc())
        })?;
    Some((date - now).to_std().unwrap_or(Duration::ZERO))
}

async fn search_endpoint_attempt(
    url: String,
    parse: fn(&str, usize) -> Vec<WebResearchResult>,
    limit: usize,
) -> SearchAttempt {
    let response = match crate::utils::shared_http_client()
        .get(url)
        .header(reqwest::header::USER_AGENT, BROWSER_USER_AGENT)
        .send()
        .await
    {
        Ok(response) => response,
        Err(error) => return SearchAttempt::Failed(format!("Direct search failed: {error}")),
    };
    let status = response.status().as_u16();
    if let Some(attempt) = rate_limited_response(status, response.headers()) {
        return attempt;
    }
    let body = match response.text().await {
        Ok(body) => body,
        Err(error) => {
            return SearchAttempt::Failed(format!("Direct search response was unreadable: {error}"))
        }
    };
    classify_search_response(status, &body, parse, limit)
}

/// Classify one search endpoint response. HTTP 202, or a success with zero
/// parsed results on a non-trivial body, is DuckDuckGo's bot challenge. A page
/// whose only anchors were ads reads as a challenge too; the fallback chain
/// still runs, so that mislabel is accepted.
fn classify_search_response(
    status: u16,
    body: &str,
    parse: fn(&str, usize) -> Vec<WebResearchResult>,
    limit: usize,
) -> SearchAttempt {
    if status == 202 {
        return SearchAttempt::Challenged;
    }
    if !(200..300).contains(&status) {
        return SearchAttempt::Failed(format!("Direct search returned HTTP {status}"));
    }
    let results = parse(body, limit);
    if results.is_empty() && body.len() > CHALLENGE_BODY_THRESHOLD {
        return SearchAttempt::Challenged;
    }
    SearchAttempt::Results(results)
}

fn browser_research_query(request: &WebResearchRequest, trusted_domains: &[String]) -> String {
    let mut parts = vec![request.query.trim().to_string()];
    if let Some(freshness) = freshness_after_filter(request.freshness.as_deref()) {
        parts.push(freshness);
    }
    if request.trusted_only.unwrap_or(false) && !trusted_domains.is_empty() {
        let sites = trusted_domains
            .iter()
            .map(|domain| format!("site:{domain}"))
            .collect::<Vec<_>>()
            .join(" OR ");
        parts.push(format!("({sites})"));
    }
    parts.join(" ")
}

fn parse_brave_results(html: &str, limit: usize) -> Vec<WebResearchResult> {
    let (Ok(anchor_re), Ok(class_re), Ok(href_re), Ok(title_re), Ok(snippet_re)) = (
        Regex::new(r#"(?is)<a\b([^>]*)>(.*?)</a>"#),
        Regex::new(r#"(?i)\bclass\s*=\s*["']([^"']*)["']"#),
        Regex::new(r#"(?i)\bhref\s*=\s*["']([^"']+)["']"#),
        Regex::new(r#"(?is)<div\b[^>]*class\s*=\s*["'][^"']*\btitle\b[^"']*["'][^>]*>(.*?)</div>"#),
        Regex::new(
            r#"(?is)<div\b[^>]*class\s*=\s*["'][^"']*\bgeneric-snippet\b[^"']*["'][^>]*>.*?<div\b[^>]*class\s*=\s*["'][^"']*\bcontent\b[^"']*["'][^>]*>(.*?)</div>"#,
        ),
    ) else {
        return Vec::new();
    };

    let mut results = Vec::new();
    for capture in anchor_re.captures_iter(html) {
        if results.len() >= limit {
            break;
        }
        let attrs = capture
            .get(1)
            .map(|value| value.as_str())
            .unwrap_or_default();
        let is_result_link = class_re
            .captures(attrs)
            .and_then(|class| class.get(1))
            .is_some_and(|class| class.as_str().split_whitespace().any(|name| name == "l1"));
        if !is_result_link {
            continue;
        }
        let Some(raw_url) = href_re
            .captures(attrs)
            .and_then(|href| href.get(1))
            .map(|value| value.as_str())
        else {
            continue;
        };
        let Some(url) = resolve_browser_result_url(raw_url, "https://search.brave.com/") else {
            continue;
        };
        if !is_http_url(&url)
            || results
                .iter()
                .any(|result: &WebResearchResult| result.url == url)
        {
            continue;
        }
        let body = capture
            .get(2)
            .map(|value| value.as_str())
            .unwrap_or_default();
        let title = title_re
            .captures(body)
            .and_then(|title| title.get(1))
            .map(|value| clean_html_text(value.as_str()))
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| clean_html_text(body));
        if title.is_empty() {
            continue;
        }
        let snippet = capture
            .get(0)
            .and_then(|matched| {
                let start = matched.end();
                let mut end = html.len().min(start + 2_500);
                while end > start && !html.is_char_boundary(end) {
                    end -= 1;
                }
                snippet_re
                    .captures(&html[start..end])
                    .and_then(|snippet| snippet.get(1))
            })
            .map(|value| truncate_snippet(&clean_html_text(value.as_str())))
            .unwrap_or_default();
        results.push(WebResearchResult {
            title,
            url,
            snippet,
            source: "Brave Search".to_string(),
        });
    }
    results
}

fn freshness_days(freshness: Option<&str>) -> Option<i64> {
    match freshness?.trim().to_ascii_lowercase().as_str() {
        "day" | "today" | "24h" => Some(1),
        "week" | "7d" => Some(7),
        "month" | "30d" => Some(30),
        "year" | "365d" => Some(365),
        _ => None,
    }
}

fn freshness_after_filter(freshness: Option<&str>) -> Option<String> {
    let days = freshness_days(freshness)?;
    let date = chrono::Utc::now().date_naive() - chrono::Duration::days(days);
    Some(format!("after:{date}"))
}

fn parse_duckduckgo_html_results(html: &str, limit: usize) -> Vec<WebResearchResult> {
    let Ok(anchor_re) = Regex::new(
        r#"(?is)<a\b[^>]*class\s*=\s*["'][^"']*\bresult__a\b[^"']*["'][^>]*href\s*=\s*["']([^"']+)["'][^>]*>(.*?)</a>"#,
    ) else {
        return Vec::new();
    };
    let snippet_re = Regex::new(
        r#"(?is)<a\b[^>]*class\s*=\s*["'][^"']*\bresult__snippet\b[^"']*["'][^>]*>(.*?)</a>"#,
    )
    .ok();
    collect_anchor_results(
        html,
        limit,
        &anchor_re,
        snippet_re.as_ref(),
        "DuckDuckGo HTML search",
    )
}

fn parse_duckduckgo_lite_results(html: &str, limit: usize) -> Vec<WebResearchResult> {
    let Ok(anchor_re) = Regex::new(
        r#"(?is)<a\b[^>]*href\s*=\s*["']([^"']+)["'][^>]*class\s*=\s*["'][^"']*\bresult-link\b[^"']*["'][^>]*>(.*?)</a>"#,
    ) else {
        return Vec::new();
    };
    let snippet_re = Regex::new(
        r#"(?is)<td\b[^>]*class\s*=\s*["'][^"']*\bresult-snippet\b[^"']*["'][^>]*>(.*?)</td>"#,
    )
    .ok();
    collect_anchor_results(
        html,
        limit,
        &anchor_re,
        snippet_re.as_ref(),
        "DuckDuckGo Lite search",
    )
}

fn collect_anchor_results(
    html: &str,
    limit: usize,
    anchor_re: &Regex,
    snippet_re: Option<&Regex>,
    source: &str,
) -> Vec<WebResearchResult> {
    let mut results = Vec::new();
    for capture in anchor_re.captures_iter(html) {
        if results.len() >= limit {
            break;
        }
        let raw_href = capture.get(1).map(|m| m.as_str()).unwrap_or_default();
        let Some(url) = resolve_browser_result_url(raw_href, "https://duckduckgo.com/") else {
            continue;
        };
        if !is_http_url(&url) {
            continue;
        }
        let title = capture
            .get(2)
            .map(|m| clean_html_text(m.as_str()))
            .unwrap_or_default();
        if title.is_empty()
            || results
                .iter()
                .any(|result: &WebResearchResult| result.url == url)
        {
            continue;
        }
        let snippet = capture
            .get(0)
            .and_then(|m| {
                let search_start = m.end();
                let search_end = html.len().min(search_start + 2_500);
                snippet_re.and_then(|re| {
                    re.captures(&html[search_start..search_end])
                        .and_then(|captures| captures.get(1))
                })
            })
            .map(|m| truncate_snippet(&clean_html_text(m.as_str())))
            .unwrap_or_default();
        results.push(WebResearchResult {
            title,
            url,
            snippet,
            source: source.to_string(),
        });
    }
    results
}

fn format_results(request: &WebResearchRequest, results: &[WebResearchResult]) -> String {
    if results.is_empty() {
        return format!(
            "Browser-default web research has no captured results for: {}",
            request.query
        );
    }

    let mut lines = vec![
        format!(
            "Browser-default web research results for: {}",
            request.query.trim()
        ),
        format!("Provider: {}", request.provider.label()),
    ];
    if request.trusted_only.unwrap_or(false) {
        lines.push(format!(
            "Trusted-only domains: {}",
            request.trusted_domains.join(", ")
        ));
    }
    lines.push(String::new());

    for (index, result) in results.iter().enumerate() {
        lines.push(format!("{}. {}", index + 1, result.title));
        lines.push(format!("   URL: {}", result.url));
        if !result.snippet.is_empty() {
            lines.push(format!("   Snippet: {}", result.snippet));
        }
        lines.push(String::new());
    }
    lines.join("\n").trim_end().to_string()
}

/// The URL a result anchor points at, with the search engine's own redirect
/// unwrapped. `None` means the anchor is not a result — unparseable, or an ad.
fn resolve_browser_result_url(raw: &str, base_url: &str) -> Option<String> {
    let href = crate::document_extract::decode_html_entities(raw.trim());
    let absolute = url::Url::parse(&href)
        .or_else(|_| url::Url::parse(base_url).and_then(|base| base.join(&href)))
        .ok()?;
    if is_ad_result_url(&absolute) {
        return None;
    }

    let redirect_target = absolute.query_pairs().find_map(|(key, value)| {
        matches!(key.as_ref(), "q" | "url" | "target" | "uddg").then(|| value.into_owned())
    });
    if let Some(value) = redirect_target {
        if is_http_url(&value) {
            // An organic-looking redirect can still land on an ad click host.
            let lands_on_ad = url::Url::parse(&value).is_ok_and(|target| is_ad_result_url(&target));
            return (!lands_on_ad).then_some(value);
        }
    }
    Some(absolute.to_string())
}

/// Sponsored links are not results. An ad is not an organic ranking signal,
/// and fetching its click URL registers an ad click from the user's network,
/// so a sponsored link is dropped outright — never unwrapped to its landing
/// page. The engine paths are host-scoped so an unrelated site's `/y.js` or
/// `/a/redirect` stays a result.
fn is_ad_result_url(url: &url::Url) -> bool {
    let host = url.host_str().unwrap_or_default();
    let on = |domain: &str| host == domain || host.ends_with(&format!(".{domain}"));
    let path = url.path();
    (on("duckduckgo.com") && path == "/y.js")
        || (on("search.brave.com") && path.starts_with("/a/redirect"))
        || (on("bing.com") && path.starts_with("/aclick"))
        || on("googleadservices.com")
        || on("doubleclick.net")
        || url
            .query_pairs()
            .any(|(key, _)| AD_QUERY_PARAMS.contains(&key.as_ref()))
}

fn is_http_url(value: &str) -> bool {
    url::Url::parse(value)
        .ok()
        .is_some_and(|url| matches!(url.scheme(), "http" | "https"))
}

fn url_matches_any_domain(url: &str, domains: &[String]) -> bool {
    let Some(host) = url::Url::parse(url)
        .ok()
        .and_then(|parsed| parsed.host_str().map(|host| host.to_ascii_lowercase()))
    else {
        return false;
    };
    domains
        .iter()
        .any(|domain| host == *domain || host.ends_with(&format!(".{domain}")))
}

fn normalize_domain(input: &str) -> Option<String> {
    let trimmed = input.trim().trim_matches('/').to_ascii_lowercase();
    if trimmed.is_empty() {
        return None;
    }
    let host = if trimmed.contains("://") {
        url::Url::parse(&trimmed)
            .ok()
            .and_then(|parsed| parsed.host_str().map(ToOwned::to_owned))?
    } else {
        trimmed
    };
    let host = host.strip_prefix("www.").unwrap_or(&host).to_string();
    (host.contains('.') && !host.contains(' ')).then_some(host)
}

fn clean_html_text(input: &str) -> String {
    crate::document_extract::html_to_text(input)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn truncate_snippet(input: &str) -> String {
    let mut output = String::new();
    for ch in input.chars() {
        if output.len() + ch.len_utf8() > MAX_SNIPPET_LEN {
            output.push('…');
            break;
        }
        output.push(ch);
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_after_accepts_seconds_and_http_dates_without_extending_past_dates() {
        let now = chrono::DateTime::parse_from_rfc3339("1994-11-06T08:49:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        for header in [
            "37",
            " 37 ",
            "Sun, 06 Nov 1994 08:49:37 GMT",
            "Sunday, 06-Nov-94 08:49:37 GMT",
            "Sun Nov  6 08:49:37 1994",
        ] {
            assert_eq!(
                retry_after_delay(header, now),
                Some(Duration::from_secs(37)),
                "{header}"
            );
        }
        assert_eq!(retry_after_delay("0", now), Some(Duration::ZERO));
        assert_eq!(
            retry_after_delay("Sun, 06 Nov 1994 08:48:37 GMT", now),
            Some(Duration::ZERO)
        );
        for header in ["", "-1", "+2", "1.5", "later", "999999999999999999999999"] {
            assert_eq!(retry_after_delay(header, now), None, "{header}");
        }
        // A future RFC 850 year 70 must mean 2070 from 2026, not Chrono's
        // fixed-pivot 1970. Its weekday must be checked against that year.
        for (year, future_year) in [(2026, 2070), (2090, 2112)] {
            let now = chrono::NaiveDate::from_ymd_opt(year, 1, 1)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap()
                .and_utc();
            let future = chrono::NaiveDate::from_ymd_opt(future_year, 1, 1)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap()
                .and_utc();
            assert_eq!(
                retry_after_delay(&future.format("%A, %d-%b-%y %H:%M:%S GMT").to_string(), now),
                Some((future - now).to_std().unwrap())
            );
        }
    }

    #[test]
    fn only_429_starts_a_cooldown_and_invalid_timing_uses_the_named_default() {
        let mut headers = reqwest::header::HeaderMap::new();
        for header in [None, Some("invalid"), Some("-1")] {
            headers.remove(reqwest::header::RETRY_AFTER);
            if let Some(header) = header {
                headers.insert(reqwest::header::RETRY_AFTER, header.parse().unwrap());
            }
            assert!(
                matches!(rate_limited_response(429, &headers), Some(SearchAttempt::RateLimited(delay)) if delay == DEFAULT_SEARCH_COOLDOWN)
            );
        }
        headers.insert(reqwest::header::RETRY_AFTER, "120".parse().unwrap());
        assert!(
            matches!(rate_limited_response(429, &headers), Some(SearchAttempt::RateLimited(delay)) if delay == Duration::from_secs(120))
        );
        for status in [200, 202, 400, 500] {
            assert!(rate_limited_response(status, &headers).is_none());
        }
    }

    #[test]
    fn cooldown_deadlines_are_endpoint_scoped_expire_and_never_shorten() {
        let cooldowns = SearchCooldowns::default();
        let now = Instant::now();
        cooldowns.extend(SearchEndpoint::Brave, now, Duration::from_secs(120));
        cooldowns.extend(
            SearchEndpoint::Brave,
            now + Duration::from_secs(10),
            Duration::from_secs(5),
        );
        assert_eq!(
            cooldowns.remaining(SearchEndpoint::Brave, now + Duration::from_secs(60)),
            Some(Duration::from_secs(60))
        );
        assert_eq!(
            cooldowns.remaining(SearchEndpoint::Brave, now + Duration::from_secs(120)),
            None
        );
        assert_eq!(
            cooldowns.remaining(SearchEndpoint::DuckDuckGoHtml, now),
            None
        );
        cooldowns.extend(SearchEndpoint::Exa, now, Duration::MAX);
        assert_eq!(
            cooldowns.remaining(SearchEndpoint::Exa, now),
            Some(DEFAULT_SEARCH_COOLDOWN)
        );
    }

    fn search_fixture() -> WebResearchResult {
        WebResearchResult {
            title: "Official results".into(),
            url: "https://investor.example.com/results".into(),
            snippet: "Verified fixture".into(),
            source: "test endpoint".into(),
        }
    }

    #[tokio::test]
    async fn cooldown_is_shared_across_queries_while_fallback_retains_failures() {
        let cooldowns = SearchCooldowns::default();
        let endpoints = [
            SearchEndpoint::Brave,
            SearchEndpoint::DuckDuckGoHtml,
            SearchEndpoint::DuckDuckGoLite,
        ];
        let mut visited = Vec::new();
        let first = collect_search_results(&endpoints, &cooldowns, |endpoint| {
            visited.push(endpoint);
            std::future::ready(match endpoint {
                SearchEndpoint::Brave => SearchAttempt::RateLimited(Duration::from_secs(120)),
                SearchEndpoint::DuckDuckGoHtml => SearchAttempt::Failed("HTTP 503".into()),
                _ => SearchAttempt::Results(vec![search_fixture()]),
            })
        })
        .await;
        assert_eq!(visited, endpoints);
        assert_eq!(first.results, vec![search_fixture()]);
        assert_eq!(first.warnings.len(), 2);
        assert!(first.warnings[0].contains("Brave search: HTTP 429"));
        assert!(first.warnings[1].contains("DuckDuckGo HTML search: HTTP 503"));
        visited.clear();
        let second = collect_search_results(&endpoints, &cooldowns, |endpoint| {
            visited.push(endpoint);
            std::future::ready(SearchAttempt::Results(vec![search_fixture()]))
        })
        .await;
        assert_eq!(visited, vec![SearchEndpoint::DuckDuckGoHtml]);
        assert_eq!(second.results, vec![search_fixture()]);
        assert!(second.warnings[0].contains("cooldown shared across queries and runs"));
        let all_cooling = collect_search_results(
            &[SearchEndpoint::Brave],
            &cooldowns,
            |_| -> std::future::Ready<SearchAttempt> {
                panic!("a cooling endpoint must not issue a request")
            },
        )
        .await;
        assert!(all_cooling.results.is_empty());
        assert!(all_cooling.limited_or_challenged);
        assert_eq!(all_cooling.warnings.len(), 1);
    }

    #[tokio::test]
    async fn successful_first_endpoint_is_unchanged_and_stops_fallback() {
        let cooldowns = SearchCooldowns::default();
        let mut calls = 0;
        let result = collect_search_results(
            &[SearchEndpoint::Exa, SearchEndpoint::Brave],
            &cooldowns,
            |endpoint| {
                assert_eq!(endpoint, SearchEndpoint::Exa);
                calls += 1;
                std::future::ready(SearchAttempt::Results(vec![search_fixture()]))
            },
        )
        .await;
        assert_eq!(calls, 1);
        assert_eq!(result.results, vec![search_fixture()]);
        assert!(result.warnings.is_empty());
        assert!(!result.limited_or_challenged);
        assert!(cooldowns
            .remaining(SearchEndpoint::Exa, Instant::now())
            .is_none());
    }

    #[test]
    fn exa_results_parse_titles_urls_and_snippets() {
        let payload = r#"{
            "requestId": "req_1",
            "results": [
                {
                    "title": "Carried interest in real estate",
                    "url": "https://example.com/carry",
                    "publishedDate": "2026-01-01T00:00:00.000Z",
                    "text": "Development promote structures typically vest over the project life."
                },
                { "url": "https://example.com/untitled" },
                { "title": "No url — dropped" },
                { "title": "Bad scheme", "url": "ftp://example.com/file" }
            ]
        }"#;
        let results = exa_results_from_json(payload, 10);
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].title, "Carried interest in real estate");
        assert_eq!(results[0].url, "https://example.com/carry");
        assert!(results[0].snippet.contains("promote structures"));
        assert_eq!(results[0].source, "exa");
        // A result without a title falls back to its URL.
        assert_eq!(results[1].title, "https://example.com/untitled");
        assert!(exa_results_from_json("not json", 10).is_empty());
        assert!(exa_results_from_json(r#"{"results": []}"#, 10).is_empty());
    }

    #[test]
    fn parses_minimal_request_as_browser_default() {
        let request = WebResearchRequest::from_tool_input(
            serde_json::json!({ "query": "open source ai coworker companies" }),
            false,
        )
        .expect("request parses");

        assert_eq!(request.query, "open source ai coworker companies");
        assert_eq!(request.provider, RetrievalProvider::BrowserDefault);
        assert_eq!(request.count, Some(DEFAULT_COUNT));
        assert_eq!(request.trusted_only, Some(false));
    }

    #[test]
    fn rejects_empty_query() {
        let error = WebResearchRequest::from_tool_input(serde_json::json!({ "query": " " }), false)
            .expect_err("empty query is invalid");

        assert_eq!(
            error.user_message(),
            "Missing non-empty 'query' parameter".to_string()
        );
    }

    #[test]
    fn accepts_alternate_query_fields_and_string_input() {
        let alias = WebResearchRequest::from_tool_input(
            serde_json::json!({ "q": "Stillman Development New Jersey", "limit": 2 }),
            false,
        )
        .expect("alias request parses");
        assert_eq!(alias.query, "Stillman Development New Jersey");
        assert_eq!(alias.count, Some(2));

        let bare = WebResearchRequest::from_tool_input(
            serde_json::json!("Stillman Development International projects"),
            false,
        )
        .expect("bare string parses");
        assert_eq!(bare.query, "Stillman Development International projects");
    }

    #[test]
    fn permission_error_does_not_request_search_api_keys() {
        let error = WebResearchError::RetrievalFailed(
            "Browser-default web research failed before returning results.".to_string(),
        );
        let message = error.user_message();

        assert!(!message.contains("BRAVE_SEARCH_API_KEY"));
        assert!(!message.contains("GLASSWORK_SEARCH_API_KEY"));
        assert!(!message.contains("GlassRouter search"));
    }

    #[test]
    fn parses_brave_server_rendered_results() {
        let html = r#"
          <div class="snippet svelte-result" data-pos="0" data-type="web">
            <div class="result-wrapper">
              <a href="https://www.espn.com/betting/world-cup" target="_self" class="svelte-link l1">
                <div class="site-name-wrapper">ESPN</div>
                <div class="title search-snippet-title" title="World Cup odds">World Cup odds</div>
              </a>
              <div class="generic-snippet">
                <div class="content desktop-default-regular">England are <strong>+470</strong> to win.</div>
              </div>
            </div>
          </div>
        "#;

        let results = parse_brave_results(html, 5);

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].title, "World Cup odds");
        assert_eq!(results[0].url, "https://www.espn.com/betting/world-cup");
        assert_eq!(results[0].snippet, "England are +470 to win.");
        assert_eq!(results[0].source, "Brave Search");
    }

    #[test]
    fn search_results_decode_html5_entities() {
        let html = r#"
          <div class="snippet svelte-result" data-pos="0" data-type="web">
            <div class="result-wrapper">
              <a href="https://example.com/england" class="svelte-link l1">
                <div class="title search-snippet-title">England&#039;s record</div>
              </a>
              <div class="generic-snippet"><div class="content">&ldquo;Don&rsquo;t stop&rdquo; &mdash; report</div></div>
            </div>
          </div>
        "#;

        let results = parse_brave_results(html, 5);

        assert_eq!(results[0].title, "England's record");
        assert_eq!(results[0].snippet, "“Don’t stop” — report");
    }

    #[test]
    fn parses_duckduckgo_html_results() {
        let html = r#"
            <div class="result">
              <a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fwww.bls.gov%2Fnews.release%2Fempsit.nr0.htm">
                Employment Situation Summary
              </a>
              <a class="result__snippet">Monthly employment data from the U.S. Bureau of Labor Statistics.</a>
            </div>
        "#;

        let results = parse_duckduckgo_html_results(html, 5);

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].title, "Employment Situation Summary");
        assert_eq!(
            results[0].url,
            "https://www.bls.gov/news.release/empsit.nr0.htm"
        );
        assert_eq!(
            results[0].snippet,
            "Monthly employment data from the U.S. Bureau of Labor Statistics."
        );
    }

    #[test]
    fn parses_duckduckgo_lite_results() {
        let html = r#"
            <tr>
              <td>1.&nbsp;</td>
              <td>
                <a rel="nofollow" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fwww.bls.gov%2Fnews.release%2Fempsit.nr0.htm" class='result-link'>
                  Employment Situation Summary
                </a>
              </td>
            </tr>
            <tr>
              <td>&nbsp;</td>
              <td class='result-snippet'>Monthly employment data from the U.S. Bureau of Labor Statistics.</td>
            </tr>
        "#;

        let results = parse_duckduckgo_lite_results(html, 5);

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].title, "Employment Situation Summary");
        assert_eq!(
            results[0].url,
            "https://www.bls.gov/news.release/empsit.nr0.htm"
        );
        assert_eq!(
            results[0].snippet,
            "Monthly employment data from the U.S. Bureau of Labor Statistics."
        );
        assert_eq!(results[0].source, "DuckDuckGo Lite search");
    }

    #[test]
    fn http_202_is_classified_as_a_bot_challenge() {
        let body = "x".repeat(14_000);
        assert!(matches!(
            classify_search_response(202, &body, parse_duckduckgo_html_results, 5),
            SearchAttempt::Challenged
        ));
    }

    #[test]
    fn success_with_zero_results_on_a_nontrivial_body_is_a_challenge() {
        let body = format!("<html><body>{}</body></html>", "challenge ".repeat(500));
        assert!(matches!(
            classify_search_response(200, &body, parse_duckduckgo_html_results, 5),
            SearchAttempt::Challenged
        ));
        // A genuinely tiny empty page is not a challenge.
        assert!(matches!(
            classify_search_response(200, "<html></html>", parse_duckduckgo_html_results, 5),
            SearchAttempt::Results(results) if results.is_empty()
        ));
    }

    #[test]
    fn no_results_messages_name_only_registered_tools() {
        let rate_limited = no_results_message(true);
        let empty = no_results_message(false);
        assert!(rate_limited.contains("rate-limiting"));
        assert!(empty.contains("No web search results"));

        let Ok(tool_name_re) = Regex::new(r"`([a-z_]+)`") else {
            panic!("tool-name pattern compiles");
        };
        for message in [&rate_limited, &empty] {
            assert!(message.contains("ask the user"));
            // Disclosure, and no remedy a desktop user cannot act on: no
            // environment variable, and no provider-search switch (the
            // Workroom tools menu no longer has one).
            assert!(message.contains("final answer"), "{message}");
            assert!(!message.contains("environment variable"), "{message}");
            assert!(!message.contains("Search through"), "{message}");
            let named: Vec<&str> = tool_name_re
                .captures_iter(message)
                .filter_map(|capture| capture.get(1))
                .map(|name| name.as_str())
                .collect();
            // The hint is useless unless it names a tool: a message that
            // dropped the backticks would otherwise pass this lock vacuously.
            assert!(!named.is_empty(), "message names no tool: {message}");
            for name in named {
                assert!(
                    crate::agent::tool_registry::find_tool(name).is_some(),
                    "message sends the model to `{name}`, which is not a registered tool: {message}"
                );
            }
        }
    }

    /// `find_tool` cannot see profile masks: `inspect` is registered everywhere
    /// yet refuses URL targets in Workbench, whose `search` still reaches the
    /// web. The hint is one static string, so while any such profile exists it
    /// must offer the path that completes there.
    #[test]
    fn no_results_messages_offer_a_path_where_inspect_refuses_urls() {
        use crate::agent::config::AgentRunProfile;
        use crate::agent::facades::{InspectMask, SearchMask};

        let inspect_refuses_urls_somewhere = [
            AgentRunProfile::Workroom,
            AgentRunProfile::GroundedResearch,
            AgentRunProfile::Workbench,
            AgentRunProfile::Chat,
            AgentRunProfile::Code,
        ]
        .into_iter()
        .any(|profile| {
            SearchMask::for_profile(profile).web && !InspectMask::for_profile(profile).urls
        });
        // Workbench today. If this stops holding, the hint can go back to
        // naming `inspect` alone.
        assert!(inspect_refuses_urls_somewhere);

        for message in [no_results_message(true), no_results_message(false)] {
            assert!(
                message.contains("attach the content"),
                "message strands a profile whose inspect refuses URLs: {message}"
            );
        }
    }

    const DUCKDUCKGO_AD_HREF: &str = "//duckduckgo.com/y.js?ad_domain=hotels.example&amp;ad_provider=bingv7aa&amp;ad_type=txad&amp;u3=https%3A%2F%2Fwww.bing.com%2Faclick%3Fld%3De8abc";

    fn duckduckgo_html_result(class: &str, href: &str, title: &str) -> String {
        format!(
            r#"<div class="result results_links results_links_deep {class}">
                 <h2 class="result__title"><a rel="nofollow" class="result__a" href="{href}">{title}</a></h2>
                 <a class="result__snippet" href="{href}">Snippet for {title}.</a>
               </div>"#
        )
    }

    #[test]
    fn duckduckgo_html_drops_ads_and_still_fills_the_limit_with_organic_results() {
        let html = [
            duckduckgo_html_result("result--ad", DUCKDUCKGO_AD_HREF, "Sponsored hotel deals"),
            duckduckgo_html_result(
                "web-result",
                "//duckduckgo.com/l/?uddg=https%3A%2F%2Fone.example%2Fhotels&amp;rut=abc",
                "First organic",
            ),
            duckduckgo_html_result(
                "web-result",
                "//duckduckgo.com/l/?uddg=https%3A%2F%2Ftwo.example%2Fhotels&amp;rut=def",
                "Second organic",
            ),
            duckduckgo_html_result(
                "web-result",
                "https://three.example/hotels",
                "Third organic",
            ),
        ]
        .join("\n");

        let top_two = parse_duckduckgo_html_results(&html, 2);
        assert_eq!(
            top_two
                .iter()
                .map(|result| result.url.as_str())
                .collect::<Vec<_>>(),
            ["https://one.example/hotels", "https://two.example/hotels"],
            "the ad must not take a slot from an organic result"
        );

        let all = parse_duckduckgo_html_results(&html, 10);
        assert_eq!(
            all.iter()
                .map(|result| result.title.as_str())
                .collect::<Vec<_>>(),
            ["First organic", "Second organic", "Third organic"]
        );
        assert_eq!(all[0].snippet, "Snippet for First organic.");
    }

    #[test]
    fn brave_drops_ad_redirect_results() {
        let html = r#"
          <div class="snippet" data-type="ad">
            <a href="https://search.brave.com/a/redirect?click_url=https%3A%2F%2Fads.example%2Fflights&amp;placement_id=abc123" class="svelte-link l1">
              <div class="title search-snippet-title">Cheap flights - sponsored</div>
            </a>
          </div>
          <div class="snippet" data-type="ad">
            <a href="/a/redirect?click_url=https%3A%2F%2Fads.example%2Fmore&amp;placement_id=def456" class="svelte-link l1">
              <div class="title search-snippet-title">More cheap flights - sponsored</div>
            </a>
          </div>
          <div class="snippet svelte-result" data-pos="0" data-type="web">
            <a href="https://flights.example/nyc-to-london" class="svelte-link l1">
              <div class="title search-snippet-title">NYC to London flights</div>
            </a>
            <div class="generic-snippet"><div class="content">Compare fares.</div></div>
          </div>
        "#;

        let results = parse_brave_results(html, 1);

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].title, "NYC to London flights");
        assert_eq!(results[0].url, "https://flights.example/nyc-to-london");
    }

    #[test]
    fn duckduckgo_lite_drops_ad_rows() {
        let html = format!(
            r#"
            <tr class="result-sponsored">
              <td>1.&nbsp;</td>
              <td><a rel="nofollow" href="{DUCKDUCKGO_AD_HREF}" class='result-link'>Sponsored hotel deals</a></td>
            </tr>
            <tr><td>&nbsp;</td><td class='result-snippet'>Book now.</td></tr>
            <tr>
              <td>2.&nbsp;</td>
              <td><a rel="nofollow" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fone.example%2Fhotels" class='result-link'>First organic</a></td>
            </tr>
            <tr><td>&nbsp;</td><td class='result-snippet'>An organic snippet.</td></tr>
        "#
        );

        let results = parse_duckduckgo_lite_results(&html, 1);

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].title, "First organic");
        assert_eq!(results[0].url, "https://one.example/hotels");
        assert_eq!(results[0].snippet, "An organic snippet.");
    }

    #[test]
    fn organic_redirects_unwrap_but_never_onto_an_ad_click_host() {
        assert_eq!(
            resolve_browser_result_url(
                "//duckduckgo.com/l/?uddg=https%3A%2F%2Fwww.bls.gov%2Fnews.release%2Fempsit.nr0.htm&amp;rut=abc",
                "https://duckduckgo.com/",
            )
            .as_deref(),
            Some("https://www.bls.gov/news.release/empsit.nr0.htm")
        );
        for ad in [
            DUCKDUCKGO_AD_HREF,
            // Each defence alone: the engine's ad path without an ad param,
            // and an ad param on a host that is not a search engine.
            "https://duckduckgo.com/y.js?u3=https%3A%2F%2Fshop.example%2F",
            "https://search.brave.com/a/redirect?x=1",
            "https://r.example/go?ad_provider=bingv7aa",
            "//duckduckgo.com/l/?uddg=https%3A%2F%2Fwww.bing.com%2Faclick%3Fld%3De8abc",
            "https://www.googleadservices.com/pagead/aclk?adurl=https://shop.example/",
            "https://ad.doubleclick.net/ddm/clk/1234",
        ] {
            assert_eq!(
                resolve_browser_result_url(ad, "https://duckduckgo.com/"),
                None,
                "{ad} is an ad, not a result"
            );
        }
    }

    #[test]
    fn organic_urls_that_only_resemble_ads_are_kept() {
        for organic in [
            "https://www.adobe.com/products/acrobat.html",
            "https://example.com/ads/y.js?ad=1",
            "https://example.com/y.js",
            "https://example.com/a/redirect?to=/pricing",
            "https://example.com/download?url=https://x.example/y",
            "https://notbing.com/aclick",
            "https://www.bing.com/search?q=aclick",
            "https://doubleclick.net.example.com/report",
            "https://duckduckgo.com/about",
        ] {
            let Ok(parsed) = url::Url::parse(organic) else {
                panic!("{organic} parses");
            };
            assert!(!is_ad_result_url(&parsed), "{organic} is not an ad");
        }

        let html = [
            duckduckgo_html_result(
                "web-result",
                "https://www.adobe.com/products/acrobat.html",
                "Adobe Acrobat",
            ),
            duckduckgo_html_result(
                "web-result",
                "https://example.com/download?url=https://x.example/y",
                "Download mirror",
            ),
        ]
        .join("\n");
        let results = parse_duckduckgo_html_results(&html, 5);
        let kept = results
            .iter()
            .map(|result| (result.title.as_str(), result.url.as_str()))
            .collect::<Vec<_>>();
        // The `url=` result is kept but reported as its param's target: the
        // redirect unwrap is not scoped to the search engine's own host.
        // Pinned so that scoping it is a deliberate change, not a silent one.
        assert_eq!(
            kept,
            [
                (
                    "Adobe Acrobat",
                    "https://www.adobe.com/products/acrobat.html"
                ),
                ("Download mirror", "https://x.example/y"),
            ]
        );
    }

    #[test]
    fn trusted_only_filters_untrusted_hosts() {
        let results = vec![
            WebResearchResult {
                title: "Trusted".to_string(),
                url: "https://docs.example.com/page".to_string(),
                snippet: String::new(),
                source: "test".to_string(),
            },
            WebResearchResult {
                title: "Other".to_string(),
                url: "https://other.test/page".to_string(),
                snippet: String::new(),
                source: "test".to_string(),
            },
        ];
        let trusted = vec!["example.com".to_string()];
        let filtered = results
            .into_iter()
            .filter(|result| url_matches_any_domain(&result.url, &trusted))
            .collect::<Vec<_>>();

        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].title, "Trusted");
    }
}
