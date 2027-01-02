//! Outbound secret redaction at the provider boundary (master plan SL6).
//!
//! Every request `LlmManager` dispatches passes its full payload through
//! [`redact_messages`] first — system prompts, user messages, assistant
//! turns, tool-call arguments, and tool results alike. Scrubbing here,
//! rather than where any single surface composes its outgoing message,
//! is the point: spreadsheet content, shell output, and file excerpts
//! travel in TOOL RESULTS, and a scrub that only covers the user's own
//! words misses them. The local conversation ledger keeps the original
//! text — the Glass Box shows the user their own data; only the wire
//! copy is redacted.
//!
//! Three pattern classes, deliberately narrow so ordinary prose,
//! formulas, and identifiers pass through untouched:
//!
//! 1. Known API-key shapes (vendor prefixes with long random tails,
//!    PEM private-key blocks, three-segment JWTs).
//! 2. URL credentials (`scheme://user:pass@host`).
//! 3. Password/secret assignments (`password = …`, `api_key: …`,
//!    `.env`-style `GROQ_API_KEY=…`, `Authorization: Bearer …`) — the key name survives, the value
//!    is replaced, and template placeholders (`<your-api-key>`,
//!    `${VAR}`, `YOUR_API_KEY`) are left alone so documentation and
//!    scaffolding stay readable.
//!
//! The scrub is idempotent: `[REDACTED]` matches none of the patterns,
//! so re-running over already-redacted history is a no-op.
//!
//! Files that can leave the machine (crash reports and the log they quote,
//! run-trace cassettes) go through [`redact_export_text`], which first
//! replaces the user's stored secrets by exact value: a key with no vendor
//! shape (a Mistral key, a connector token) matches no pattern. The log adds
//! URL query credentials (`?token=…`, [`redact_log_text`]). Both rules stay
//! off the model wire: there a query parameter is data, and a spreadsheet's
//! URL cell (`?sort_key=price`) must reach the model with the cells after it.

use super::traits::Message;
use parking_lot::RwLock;
use regex::Regex;
use ring::hmac;
use std::hash::{BuildHasher, RandomState};
use std::sync::OnceLock;

pub const REDACTED: &str = "[REDACTED]";

/// Values shorter than this are not redacted by value: no credential is that
/// short, and replacing a short word everywhere would garble a report.
const MIN_STORED_SECRET_CHARS: usize = 8;

// Keep matching rotated/deleted values until exit, without retaining the
// plaintext. A randomized prefix hash skips HMAC work on ordinary log text.
// A prefix collision never decides a match. Only the full HMAC does.
struct Fingerprint {
    prefix: u64,
    bytes: usize,
    tag: hmac::Tag,
}

struct RedactionIndex {
    prefixes: RandomState,
    key: hmac::Key,
    entries: RwLock<Vec<Fingerprint>>,
}

// Only registration initializes this. Panic reporting must never initialize
// a key, block on OnceLock initialization or query the vault.
static STORED_SECRETS: OnceLock<Option<RedactionIndex>> = OnceLock::new();

/// Vendor key shapes and bearer-credential formats replaced wholesale.
/// Every pattern requires a long random tail so short prose tokens
/// ("sk-1", "ghp_test") never match.
fn token_patterns() -> &'static [Regex] {
    static PATTERNS: OnceLock<Vec<Regex>> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        [
            // PEM private-key blocks. The body charset excludes '-'
            // (PEM base64 uses +/), so the match stops at the END
            // marker on its own — and a truncated block with no END
            // marker (a capped tool result) is still swallowed.
            r"-----BEGIN [A-Z ]*PRIVATE KEY-----[^-]*(?:-----END [A-Z ]*PRIVATE KEY-----)?",
            // OpenAI / Anthropic style: sk-…, sk-ant-…, sk-proj-….
            r"\bsk-[A-Za-z0-9_-]{20,}\b",
            // Stripe secret/restricted keys (underscore family).
            r"\b(?:sk|rk)_(?:live|test)_[A-Za-z0-9]{16,}\b",
            // GitHub tokens: classic + fine-grained.
            r"\bgh[pousr]_[A-Za-z0-9]{36,}\b",
            r"\bgithub_pat_[A-Za-z0-9_]{22,}\b",
            // Groq API keys.
            r"\bgsk_[A-Za-z0-9]{20,}\b",
            // xAI and NVIDIA keys (providers this build lists), and the
            // Hugging Face, Tavily, Perplexity and Cerebras keys agents meet
            // beside them.
            r"\bxai-[A-Za-z0-9]{20,}\b",
            r"\bnvapi-[A-Za-z0-9_-]{20,}\b",
            r"\bhf_[A-Za-z0-9]{30,}\b",
            r"\btvly-[A-Za-z0-9_-]{20,}\b",
            r"\bpplx-[A-Za-z0-9]{20,}\b",
            r"\bcsk-[A-Za-z0-9]{20,}\b",
            // GlassWork desktop tokens: `gw_live_`/`gw_test_` + 24 random
            // bytes in base64url (apps/cloud-api/src/routes/account.ts).
            r"\bgw_(?:live|test)_[A-Za-z0-9_-]{32,}",
            // GitLab personal access tokens.
            r"\bglpat-[A-Za-z0-9_-]{20,}\b",
            // Slack bot/user/app/legacy tokens.
            r"\bxox[baprs]-[A-Za-z0-9-]{10,}\b",
            // AWS access key ids (the id alone identifies the account;
            // the paired secret is caught by the env-assignment class,
            // `AWS_SECRET_ACCESS_KEY=…`).
            r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b",
            // Google API keys.
            r"\bAIza[0-9A-Za-z_-]{35}\b",
            // npm automation tokens.
            r"\bnpm_[A-Za-z0-9]{36}\b",
            // Three-segment JWTs (header always base64-encodes '{"').
            r"\beyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{5,}\b",
            // Fernet tokens (Python `cryptography`, OpenStack Keystone): the
            // version byte 0x80 and a timestamp's zero high bytes encode as
            // `gAAAAA`, then IV, ciphertext and HMAC in base64url.
            r"\bgAAAAA[A-Za-z0-9_-]{40,}={0,2}",
        ]
        .iter()
        .map(|pattern| Regex::new(pattern).expect("redaction pattern compiles"))
        .collect()
    })
}

/// `scheme://user:pass@host` — the credential pair goes, the URL stays
/// routable. A bare `user@host` (no password) is left alone.
fn url_credential_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(r"(?P<scheme>[A-Za-z][A-Za-z0-9+.-]*://)[^/@\s:]+:[^/@\s]+@")
            .expect("url credential pattern compiles")
    })
}

/// A URL query parameter whose name ends in a credential word: `?token=…`,
/// `&api_key=…`, `&access_token=…`, a presigned URL's `X-Amz-Signature=…`.
/// The name survives; a value of eight or more characters is replaced. The
/// value stops where the assignment classes' does, at `,` and `;`. Log only
/// ([`redact_log_text`]).
fn url_query_credential_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(
            r"(?i)(?P<key>[?&][A-Za-z0-9_.-]*(?:token|key|secret|password|passwd|signature|sig|credential|auth))(?P<op>=)(?P<value>[^&#\s\x22'<>(),;]{8,})",
        )
        .expect("url query credential pattern compiles")
    })
}

/// `password = hunter2secret`, `api_key: "…"`, `client_secret=…`.
/// The key name and operator survive; only the value is replaced.
fn assignment_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(
            r#"(?i)\b(?P<key>password|passwd|pwd|secret|api[_-]?key|apikey|access[_-]?token|auth[_-]?token|refresh[_-]?token|client[_-]?secret|private[_-]?key)(?P<op>\s*[:=]\s*)(?P<value>"[^"\n]{4,}"|'[^'\n]{4,}'|[^\s"',;]{8,})"#,
        )
        .expect("assignment pattern compiles")
    })
}

/// `.env`-style assignments: `GROQ_API_KEY=…`, `DATABASE_PASSWORD=…`,
/// `AWS_SECRET_ACCESS_KEY=…`, `HF_TOKEN=…`. The assignment class above
/// needs the secret word to start the key, so these prefixed names miss it.
/// This class is case-SENSITIVE and matches only SCREAMING_SNAKE names,
/// where a KEY/TOKEN/SECRET/PASSWORD segment reliably names a credential;
/// lowercase code (`password_hash = bcrypt(x)`, `max_tokens = …`) is left
/// to the narrower class so code sent to the model stays intact.
fn env_assignment_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(
            r#"\b(?P<key>(?:[A-Z0-9]+_)*(?:PASSWORD|PASSWD|PWD|SECRET|TOKEN|KEY|APIKEY)(?:_[A-Z0-9]+)*)(?P<op>\s*[:=]\s*)(?P<value>"[^"\n]{4,}"|'[^'\n]{4,}'|[^\s"',;]{8,})"#,
        )
        .expect("env assignment pattern compiles")
    })
}

/// `Authorization: Bearer <token>` and `Authorization: Basic <b64>`
/// headers, including inside quoted curl snippets and JSON
/// (`"Authorization": "Bearer …"`).
fn authorization_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(r#"(?i)\b(?P<scheme>authorization["']?\s*[:=]\s*["']?(?:bearer|basic|token)\s+)[A-Za-z0-9._~+/=-]{8,}"#)
            .expect("authorization pattern compiles")
    })
}

/// Values the assignment class must NOT redact: template placeholders
/// and non-secrets that merely sit after a secret-shaped key.
fn is_placeholder(value: &str) -> bool {
    let inner = value.trim_matches(|c| c == '"' || c == '\'');
    if inner.len() < 4 {
        return true;
    }
    // Angle-bracket, brace, and env-var templates: <your-api-key>,
    // {token}, ${SECRET}, %s, $VAR.
    if inner.starts_with('<')
        || inner.starts_with('{')
        || inner.starts_with("${")
        || inner.starts_with('$')
        || inner.starts_with('%')
    {
        return true;
    }
    // SCREAMING_SNAKE placeholders reference an env var by name rather
    // than carrying a value (YOUR_API_KEY, MY_SECRET_TOKEN).
    if inner
        .chars()
        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
    {
        return true;
    }
    // Literal keywords and ellipses.
    let lower = inner.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "none" | "null" | "true" | "false" | "redacted" | "[redacted]" | "changeme" | "xxxx"
    ) || inner
        .chars()
        .all(|c| c == '.' || c == '*' || c == 'x' || c == 'X')
    {
        return true;
    }
    // Pure numbers are ids, ports, and limits — not secrets.
    inner.chars().all(|c| c.is_ascii_digit())
}

/// Scrub one text block. Applied to every outbound string; must be
/// deterministic and idempotent.
pub fn redact_text(text: &str) -> String {
    let mut result = std::borrow::Cow::Borrowed(text);

    for pattern in token_patterns() {
        if let std::borrow::Cow::Owned(replaced) = pattern.replace_all(&result, REDACTED) {
            result = std::borrow::Cow::Owned(replaced);
        }
    }

    if let std::borrow::Cow::Owned(replaced) =
        url_credential_pattern().replace_all(&result, format!("${{scheme}}{REDACTED}@"))
    {
        result = std::borrow::Cow::Owned(replaced);
    }

    if let std::borrow::Cow::Owned(replaced) =
        authorization_pattern().replace_all(&result, format!("${{scheme}}{REDACTED}"))
    {
        result = std::borrow::Cow::Owned(replaced);
    }

    for pattern in [assignment_pattern(), env_assignment_pattern()] {
        result = redact_values(pattern, result);
    }

    result.into_owned()
}

/// Remember a value the credential store holds, so [`redact_export_text`]
/// replaces it wherever it appears. Surrounding whitespace is dropped: the
/// trimmed value sits inside every spelling a request or a log line carries.
/// A value under [`MIN_STORED_SECRET_CHARS`] is ignored.
pub fn remember_stored_secret(value: &str) {
    let value = value.trim();
    if value.chars().count() < MIN_STORED_SECRET_CHARS {
        return;
    }
    let Some(index) = STORED_SECRETS.get_or_init(|| {
        let key = hmac::Key::generate(hmac::HMAC_SHA256, &ring::rand::SystemRandom::new()).ok()?;
        Some(RedactionIndex {
            prefixes: RandomState::new(),
            key,
            entries: RwLock::new(Vec::new()),
        })
    }) else {
        return; // Entropy failure suppresses all export text below.
    };
    let bytes = value.as_bytes();
    let tag = hmac::sign(&index.key, bytes);
    let mut entries = index.entries.write();
    if !entries
        .iter()
        .any(|entry| entry.tag.as_ref() == tag.as_ref())
    {
        entries.push(Fingerprint {
            prefix: index.prefixes.hash_one(&bytes[..MIN_STORED_SECRET_CHARS]),
            bytes: bytes.len(),
            tag,
        });
    }
}

/// Scan the original text so overlapping values cannot expose one another's
/// tails. Merge matched ranges before emitting their replacement.
fn redact_stored_secrets(text: &str) -> std::borrow::Cow<'_, str> {
    use std::borrow::Cow;
    let index = match STORED_SECRETS.get() {
        None => return Cow::Borrowed(text),
        Some(None) => return Cow::Borrowed(REDACTED),
        Some(Some(index)) => index,
    };
    // A panic on a thread already reading must not wait on a queued writer.
    let entries = index.entries.read_recursive();
    let mut result = String::new();
    let mut end = 0;
    for (start, _) in text.char_indices() {
        let rest = &text[start..];
        let Some(prefix) = rest.as_bytes().get(..MIN_STORED_SECRET_CHARS) else {
            break;
        };
        let hash = index.prefixes.hash_one(prefix);
        for entry in entries.iter().filter(|entry| entry.prefix == hash) {
            let Some(candidate) = rest.get(..entry.bytes) else {
                continue;
            };
            if hmac::verify(&index.key, candidate.as_bytes(), entry.tag.as_ref()).is_ok() {
                if start >= end {
                    result.push_str(&text[end..start]);
                    result.push_str(REDACTED);
                }
                end = end.max(start + entry.bytes);
            }
        }
    }
    if end == 0 {
        return Cow::Borrowed(text);
    }
    result.push_str(&text[end..]);
    Cow::Owned(result)
}

/// Scrub text bound for a file that can leave the machine: a crash report,
/// the log it quotes, a run-trace cassette. Stored secrets go first by exact
/// value (they may have no recognizable shape, and a shape pattern that ate
/// part of one first would leave the rest unmatched), then [`redact_text`].
pub fn redact_export_text(text: &str) -> String {
    redact_text(&redact_stored_secrets(text))
}

/// A field name whose entire value is a credential, whatever it looks like.
fn secret_field_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(
            r"(?i)password|passwd|secret|api[_-]?key|private[_-]?key|authorization|token$|^pin$",
        )
        .expect("secret field pattern compiles")
    })
}

/// [`redact_export_text`] for text that may be JSON, such as a tool call's
/// input. The text patterns do not see `"api_key":"…"`, where a quote parts
/// the name from the colon, so JSON is walked: a value under a secret name
/// goes whole and every other string is scrubbed as text. A string that is
/// itself JSON is walked too. Text that is not JSON is scrubbed as text.
pub(crate) fn redact_export_json(text: &str) -> String {
    use serde_json::Value;
    fn walk(value: &mut Value) {
        match value {
            Value::String(text) => *text = redact_export_json(text),
            Value::Array(items) => items.iter_mut().for_each(walk),
            Value::Object(fields) => fields.iter_mut().for_each(|(name, field)| {
                if secret_field_pattern().is_match(name) {
                    *field = Value::String(REDACTED.to_string());
                } else {
                    walk(field);
                }
            }),
            _ => {}
        }
    }
    match serde_json::from_str::<Value>(text) {
        Ok(mut value @ (Value::Object(_) | Value::Array(_))) => {
            walk(&mut value);
            value.to_string()
        }
        _ => redact_export_text(text),
    }
}

/// Scrub one line of the log file crash reports quote: [`redact_export_text`],
/// plus URL query credentials, which a connector or provider error can
/// carry in its URL.
pub fn redact_log_text(text: &str) -> String {
    let text = redact_export_text(text);
    redact_values(url_query_credential_pattern(), text.into()).into_owned()
}

/// Replace the `value` group of every `pattern` match that is not a
/// placeholder, keeping its `key` and `op` groups.
fn redact_values<'a>(
    pattern: &Regex,
    text: std::borrow::Cow<'a, str>,
) -> std::borrow::Cow<'a, str> {
    let assigned = pattern.replace_all(&text, |caps: &regex::Captures<'_>| {
        let value = caps.name("value").map(|m| m.as_str()).unwrap_or("");
        if is_placeholder(value) {
            caps.get(0).map(|m| m.as_str()).unwrap_or("").to_string()
        } else {
            format!("{}{}{REDACTED}", &caps["key"], &caps["op"])
        }
    });
    match assigned {
        std::borrow::Cow::Owned(replaced) => std::borrow::Cow::Owned(replaced),
        std::borrow::Cow::Borrowed(_) => text,
    }
}

/// Credential-safe, bounded diagnostic text — the one rule for provider
/// errors, transport causes, and search excerpts. The active credential goes
/// first by exact match (it may have no recognizable shape), then known
/// credential shapes, and only then is the text cut to `max_chars`, so
/// truncation can never expose part of a secret. A cut is marked with `…`.
pub(crate) fn bounded(text: &str, api_key: Option<&str>, max_chars: usize) -> String {
    let text = scrub_key(text, api_key);
    let safe = redact_text(&text);
    let mut bounded: String = safe.chars().take(max_chars).collect();
    if safe.chars().count() > max_chars {
        bounded.push('…');
    }
    bounded
}

/// Remove the active credential by exact match. An empty key removes nothing.
pub(super) fn scrub_key(text: &str, api_key: Option<&str>) -> String {
    match api_key.filter(|key| !key.is_empty()) {
        Some(key) => text.replace(key, REDACTED),
        None => text.to_owned(),
    }
}

/// Scrub a full outbound payload: every message's content and every
/// assistant tool-call's arguments. Images (base64 pixels) pass
/// through — pattern scans on encoded bytes see nothing.
pub fn redact_messages(messages: Vec<Message>) -> Vec<Message> {
    messages
        .into_iter()
        .map(|mut message| {
            if !message.content.is_empty() {
                message.content = redact_text(&message.content);
            }
            if let Some(tool_calls) = message.tool_calls.as_mut() {
                for call in tool_calls {
                    call.function.arguments = redact_text(&call.function.arguments);
                }
            }
            message
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::traits::{ToolCall, ToolCallFunction};
    use super::*;

    #[test]
    fn vendor_key_shapes_are_redacted() {
        for secret in [
            "sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "sk-proj-AAAAAAAAAAAAAAAAAAAAAAAA",
            "sk_live_AbCdEfGhIjKlMnOpQrSt",
            "ghp_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "github_pat_11AAAAAAA0AAAAAAAAAAAA_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "glpat-AAAAAAAAAAAAAAAAAAAA",
            "xoxb-1234567890-0987654321-AbCdEfGhIjKl",
            "AKIAIOSFODNN7EXAMPLE",
            "AIzaSyA-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "npm_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "gsk_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "gw_live_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "gw_test_AAAA-AAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.SflKxwRJSMeKKF2QT4",
        ] {
            let text = format!("found {secret} in the file");
            let redacted = redact_text(&text);
            assert!(!redacted.contains(secret), "leaked: {secret}");
            assert!(redacted.contains(REDACTED), "no marker for: {secret}");
        }
    }

    /// Keys of providers this build lists (xAI, NVIDIA) and of the services
    /// agents meet beside them, and a header quoted in a JSON error body.
    #[test]
    fn provider_key_shapes_and_quoted_headers_are_redacted() {
        for secret in [
            "xai-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "nvapi-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA-AAAAAAAAAAAAAAAAAAAA",
            "hf_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "tvly-dev-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "pplx-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "csk-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        ] {
            let redacted = redact_text(&format!("Incorrect API key provided: {secret}."));
            assert!(!redacted.contains(secret), "leaked: {secret}");
        }
        assert_eq!(
            redact_text(r#"{"Authorization": "Bearer abcdefghijklmnop1234"}"#),
            format!(r#"{{"Authorization": "Bearer {REDACTED}"}}"#)
        );
        for untouched in ["the xai-grok model", "hf_hub_download", "csk-1"] {
            assert_eq!(redact_text(untouched), untouched);
        }
    }

    /// In the log, a credential in a URL's query (`?token=`, `&api_key=`, a
    /// presigned URL's signature) goes; the parameter name and the rest of
    /// the line stay, a CSV row's later cells included.
    #[test]
    fn url_query_credentials_are_redacted_in_the_log() {
        assert_eq!(
            redact_log_text("for url (https://mcp.example.test/mcp?token=abc123def456ghi&team=7)"),
            format!("for url (https://mcp.example.test/mcp?token={REDACTED}&team=7)")
        );
        assert_eq!(
            redact_log_text("Q3,https://x.test/r?api_key=AbCdEf123456,41250.75,East"),
            format!("Q3,https://x.test/r?api_key={REDACTED},41250.75,East")
        );
        for (text, secret) in [
            (
                "https://x.test/v1?api_key=AbCdEf123456",
                "AbCdEf123456",
            ),
            (
                "https://b.s3.test/o?X-Amz-Credential=AKID20261018&X-Amz-Signature=9f8e7d6c5b4a3210",
                "9f8e7d6c5b4a3210",
            ),
            ("https://x.test/hook?access_token=ya29.a0AbCdEf", "ya29.a0AbCdEf"),
            ("password = hunter2secret9", "hunter2secret9"),
        ] {
            assert!(!redact_log_text(text).contains(secret), "{text}");
        }
        for untouched in [
            "https://x.test/search?q=token&page=2",
            "https://x.test/list?sort_key=name",
            "https://x.test/v1?api_key=YOUR_API_KEY",
            "https://x.test/v1?key={key}",
            "https://x.test/books?author=alexexample",
        ] {
            assert_eq!(redact_log_text(untouched), untouched);
        }
        let once = redact_log_text("https://x.test/v1?token=abc123def456ghi");
        assert_eq!(redact_log_text(&once), once);
    }

    /// On the model wire a query parameter is data: a spreadsheet's URL cell
    /// (`sort_key=price`, `pageToken=…`) and the cells after it reach the
    /// model as written. Only the log redacts query credentials.
    #[test]
    fn url_query_parameters_reach_the_model_unchanged() {
        for text in [
            "Q3,https://shop.example.com/p?sort_key=price,41250.75,East",
            "7,https://x.example/r?cache_key=v2,1999.00",
            "=HYPERLINK(\"https://bi.example/r?partition_key=customer_region\",\"Report\")",
            "https://api.example/items?pageToken=CgkIARIFCgNhYmM&lookup_key=standard_monthly",
        ] {
            assert_eq!(redact_text(text), text);
        }
        let row = "East,https://shop.example.com/p?sort_key=created_at_desc,41250.75,1999.00";
        let messages = redact_messages(vec![Message::tool_result("call-1", row)]);
        assert_eq!(messages[0].content, row);
    }

    #[test]
    fn pem_private_key_blocks_go_even_when_truncated() {
        let full = "prefix\n-----BEGIN RSA PRIVATE KEY-----\nMIIEow\nAAAA\n-----END RSA PRIVATE KEY-----\nsuffix";
        let redacted = redact_text(full);
        assert!(!redacted.contains("MIIEow"));
        assert!(redacted.contains("prefix"));
        assert!(redacted.contains("suffix"));

        let truncated = "-----BEGIN PRIVATE KEY-----\nMIIEow\nAAAA";
        assert_eq!(redact_text(truncated), REDACTED);
    }

    #[test]
    fn url_credentials_are_stripped_and_plain_urls_survive() {
        assert_eq!(
            redact_text("fetch https://example-user:hunter2pass@db.example.com/prod"),
            format!("fetch https://{REDACTED}@db.example.com/prod")
        );
        for untouched in [
            "see https://example.com/path?query=1",
            "email person@example.com",
            "postgres://db.example.com:5432/prod",
        ] {
            assert_eq!(redact_text(untouched), untouched);
        }
    }

    #[test]
    fn password_assignments_keep_the_key_and_lose_the_value() {
        assert_eq!(
            redact_text("password = hunter2secret9"),
            format!("password = {REDACTED}")
        );
        assert_eq!(
            redact_text(r#"api_key: "abc123def456""#),
            format!("api_key: {REDACTED}")
        );
        assert_eq!(
            redact_text("export CLIENT_SECRET=9f8e7d6c5b4a3210"),
            format!("export CLIENT_SECRET={REDACTED}")
        );
        assert_eq!(
            redact_text("Authorization: Bearer abcdef123456789"),
            format!("Authorization: Bearer {REDACTED}")
        );
    }

    #[test]
    fn env_style_assignments_keep_the_name_and_lose_the_value() {
        for (text, expected) in [
            ("GROQ_API_KEY=abcd1234efgh5678", "GROQ_API_KEY="),
            ("DATABASE_PASSWORD=hunter2hunter2xx", "DATABASE_PASSWORD="),
            (
                "AWS_SECRET_ACCESS_KEY=wJalrXUtnFEMIK7MDENGbPxRfiCYEXAMPLEKEY",
                "AWS_SECRET_ACCESS_KEY=",
            ),
            ("export HF_TOKEN=abcd1234efgh5678", "export HF_TOKEN="),
            (
                "STRIPE_SECRET_KEY: \"abcd1234efgh5678\"",
                "STRIPE_SECRET_KEY: ",
            ),
        ] {
            assert_eq!(redact_text(text), format!("{expected}{REDACTED}"), "{text}");
        }
    }

    #[test]
    fn placeholders_and_ordinary_prose_pass_through() {
        for untouched in [
            "api_key = <your-api-key>",
            "api_key: ${OPENAI_API_KEY}",
            "password = YOUR_PASSWORD_HERE",
            "secret: null",
            "api_key = \"...\"",
            "password: ********",
            "max_tokens: 409600",
            "the password policy requires twelve characters",
            "=SUM(Sheet1!A1:B2)",
            "Total tokens used: 48213",
            "port = 5432",
            "MAX_TOKENS=4096000",
            "OPENAI_API_KEY=${OPENAI_API_KEY}",
            "OPENAI_API_KEY=YOUR_KEY_HERE",
            "MONKEY=bananas12345",
            "password_hash = bcrypt(x)",
            "let max_tokens = config.max_tokens;",
        ] {
            assert_eq!(redact_text(untouched), untouched, "false positive");
        }
    }

    #[test]
    fn bounded_scrubs_the_exact_key_and_known_shapes_before_a_unicode_bound() {
        let detail = format!(
            "server_error: active=ARBITRARY_UPPERCASE_KEY; Authorization: Bearer abcdef123456789; sk-proj-abcdefghijklmnopqrstuvwx; {}",
            "é".repeat(900)
        );
        let cut = bounded(&detail, Some("ARBITRARY_UPPERCASE_KEY"), 800);
        assert!(cut.starts_with("server_error:"));
        assert_eq!(cut.chars().count(), 801);
        assert!(cut.ends_with('…'));
        for secret in ["ARBITRARY_UPPERCASE_KEY", "abcdef123456789", "sk-proj-"] {
            assert!(!cut.contains(secret), "leaked {secret}");
        }
        assert_eq!(bounded("short", Some(""), 800), "short");
        assert_eq!(bounded("exactly", None, 7), "exactly");
    }

    #[test]
    fn fernet_tokens_are_redacted() {
        let token = "gAAAAABo8B1AZ3hKq9vL2mN4pR7sT0uW1xY5zA8bC6dE-fG_hJ2kL3mN4pQ5rS6tU7vW8xY9zA0bC1dE2fG3hJ4kL5mN6pQ7rS8tU9vW==";
        let redacted = redact_text(&format!(r#"{{"blob": "{token}"}}"#));
        assert_eq!(redacted, format!(r#"{{"blob": "{REDACTED}"}}"#));
        // Not a token: too short, or inside a longer base64 run.
        for untouched in [
            "gAAAAABo8B1A",
            "xgAAAAABo8B1AZ3hKq9vL2mN4pR7sT0uW1xY5zA8bC6dE",
        ] {
            assert_eq!(redact_text(untouched), untouched);
        }
    }

    /// A stored secret with no vendor shape goes by exact value in exported
    /// text, before the shape patterns run; the model wire is unchanged.
    #[test]
    fn stored_secrets_are_redacted_by_value_in_exports_only() {
        let key = "Qm7vTz2KpX9rWc4LhN8sYb3Fj6Dg";
        let text = format!(r#"{{"note": "{key}"}}"#);
        assert_eq!(redact_export_text(&text), text, "not yet stored");
        remember_stored_secret(&format!("  {key}\n"));
        remember_stored_secret(key);
        assert_eq!(
            redact_export_text(&text),
            format!(r#"{{"note": "{REDACTED}"}}"#)
        );
        assert_eq!(
            redact_log_text(&format!("connector failed: {key}")),
            format!("connector failed: {REDACTED}")
        );
        assert_eq!(redact_text(&text), text, "the model wire keeps shape rules");
        assert_eq!(
            {
                let index = STORED_SECRETS.get().unwrap().as_ref().unwrap();
                index
                    .entries
                    .read()
                    .iter()
                    .filter(|entry| {
                        hmac::verify(&index.key, key.as_bytes(), entry.tag.as_ref()).is_ok()
                    })
                    .count()
            },
            1
        );

        // A value that contains another goes whole.
        let longer = format!("{key}Ab12Cd34");
        remember_stored_secret(&longer);
        assert_eq!(redact_export_text(&longer), REDACTED);

        // Too short to be a credential: never redacted by value.
        remember_stored_secret("Ab3d5f7");
        assert_eq!(redact_export_text("Ab3d5f7"), "Ab3d5f7");
    }

    #[test]
    fn fingerprints_cover_overlaps_unicode_and_repeated_values() {
        remember_stored_secret("αβγδ123456");
        remember_stored_secret("123456🦀xyz");
        let text = "前αβγδ123456🦀xyz後 αβγδ123457 αβγδ123456αβγδ123456";
        assert_eq!(
            redact_stored_secrets(text),
            "前[REDACTED]後 αβγδ123457 [REDACTED][REDACTED]"
        );
    }

    #[test]
    fn redaction_is_idempotent() {
        let text = "password = hunter2secret9 and sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAA plus https://u:pw@host/x";
        let once = redact_text(text);
        assert_eq!(redact_text(&once), once);
    }

    #[test]
    fn full_payload_is_scrubbed_across_roles_and_tool_calls() {
        let messages = vec![
            Message::system("Context: deploy with password = hunter2secret9"),
            Message::user("my key is sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAA"),
            Message::assistant_with_tool_calls(
                "checking",
                vec![ToolCall {
                    id: "call-1".to_string(),
                    function: ToolCallFunction {
                        name: "shell".to_string(),
                        arguments:
                            r#"{"command":"curl -H 'Authorization: Bearer abcdef123456789'"}"#
                                .to_string(),
                    },
                }],
            ),
            Message::tool_result(
                "call-1",
                "cell B2 contains ghp_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            ),
        ];

        let redacted = redact_messages(messages);
        let dump = serde_json::to_string(&redacted).expect("serialize");
        assert!(!dump.contains("hunter2secret9"));
        assert!(!dump.contains("sk-ant-api03"));
        assert!(!dump.contains("Bearer abcdef123456789"));
        assert!(!dump.contains("ghp_"));
        // Structure survives: ids, names, and non-secret text unchanged.
        assert!(dump.contains("call-1"));
        assert!(dump.contains("checking"));
        assert!(dump.contains("cell B2 contains"));
    }
}
