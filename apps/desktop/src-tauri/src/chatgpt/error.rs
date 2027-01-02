//! Why a request on the ChatGPT plan could not be answered, in the words the
//! person reads. OpenAI's structured `code` decides before any general rule:
//! a plan limit arrives as a 429 and must never be retried.

use serde_json::Value;

/// The plan's limit, or the limit the person set for GlassWork in ChatGPT.
/// A type of its own, so the run ends with a code the window can answer with
/// Manage usage and Choose another model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("GlassWork has reached its ChatGPT limit.")]
pub(crate) struct LimitReached;

/// The sign-in itself can't serve a request.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum SessionError {
    #[error("You're signed out of ChatGPT, so GlassWork can't use your ChatGPT plan. Sign in again in Settings > Models, or choose another model.")]
    SignedOut,
    /// Whoever ended it, the person included, signing in again mends it: the
    /// words only offer that, and never say the plan is unavailable.
    #[error("Your ChatGPT connection has ended. Reconnect in Settings > Models to keep using your plan in GlassWork, or choose another model.")]
    Ended,
    #[error("GlassWork is signed in to ChatGPT, but plan use is off. Turn it on in Settings > Models, or choose another model.")]
    PlanOff,
    /// Plan use was on, and OpenAI's last answer no longer allows it. OpenAI
    /// does not say why, so the reasons are only possible ones.
    #[error("OpenAI no longer lets GlassWork use your ChatGPT plan. Your plan may have changed, or access may have been removed in ChatGPT's settings. Turn on plan use again in Settings > Models, or choose another model.")]
    PlanStopped,
    #[error("GlassWork could not reach OpenAI to renew your ChatGPT sign-in. You are still signed in. Check your internet connection, then try again.")]
    Unreachable,
    #[error("OpenAI did not renew your ChatGPT sign-in ({0}). You are still signed in. Try again in a moment.")]
    NotRenewed(&'static str),
    #[error("GlassWork could not read or save your ChatGPT sign-in on this device, so it sent nothing: {0}")]
    Storage(String),
}

/// How OpenAI refused one plan request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Refusal {
    Limit,
    /// Worth a few tries with growing waits; the text is for the last one.
    Unavailable(String),
    /// The access token was not accepted: find out whether the sign-in still
    /// stands before saying so.
    Unauthorized(String),
    Other(String),
}

impl Refusal {
    /// `code` is OpenAI's structured code, `detail` its scrubbed message.
    pub(crate) fn new(
        status: Option<u16>,
        code: Option<&str>,
        param: Option<&str>,
        detail: &str,
        request_id: Option<&str>,
    ) -> Self {
        let plain = match code {
            Some("subscription_sharing_usage_limit_exceeded") => return Self::Limit,
            Some("subscription_sharing_user_not_eligible") => {
                "OpenAI does not let GlassWork use this account's ChatGPT plan. It may not be a Plus or Pro plan, it may have changed, or its workspace may not allow it.".to_string()
            }
            Some(
                "subscription_sharing_usage_unavailable" | "subscription_sharing_user_unavailable",
            ) => "OpenAI can't check your ChatGPT plan right now.".to_string(),
            Some("subscription_sharing_unsupported_capability") => match param {
                Some(param) => format!(
                    "OpenAI does not offer part of this request on a ChatGPT plan ({param})."
                ),
                None => "OpenAI does not offer part of this request on a ChatGPT plan.".to_string(),
            },
            Some("subscription_sharing_route_not_supported") => {
                "OpenAI does not take this kind of request on a ChatGPT plan.".to_string()
            }
            Some("subscription_sharing_invalid_user") => {
                "OpenAI did not accept your ChatGPT sign-in for this request.".to_string()
            }
            Some(
                "chatpass_v2_scope_not_authorized" | "chatpass_v2_invalid_authorization_context",
            ) => "OpenAI says that your ChatGPT sign-in does not allow plan use in GlassWork.".to_string(),
            _ if status == Some(503) => "ChatGPT plan use is unavailable right now.".to_string(),
            _ if status == Some(401) => {
                "OpenAI did not accept your ChatGPT sign-in for this request.".to_string()
            }
            _ => "OpenAI refused this request on your ChatGPT plan.".to_string(),
        };
        let mut text = plain;
        if !detail.is_empty() {
            text.push_str(&format!(" OpenAI said: {}", detail.trim_end_matches('.')));
            text.push('.');
        }
        let reference = [
            code.map(|code| format!("code {code}")),
            request_id.map(|id| format!("request id {id}")),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(", ");
        if !reference.is_empty() {
            text.push_str(&format!(" ({reference})"));
        }
        let unavailable = status == Some(503)
            || matches!(
                code,
                Some(
                    "subscription_sharing_usage_unavailable"
                        | "subscription_sharing_user_unavailable"
                )
            );
        if unavailable {
            Self::Unavailable(text)
        } else if status == Some(401) || code == Some("subscription_sharing_invalid_user") {
            Self::Unauthorized(text)
        } else {
            Self::Other(text)
        }
    }

    /// The refusal in an HTTP answer: `{"error":{…}}`, or the `{"detail":…}`
    /// that OpenAI's admission check sends before a request is let in.
    pub(crate) fn from_http(
        status: u16,
        body: &str,
        request_id: Option<&str>,
        token: &str,
    ) -> Self {
        let parsed: Value = serde_json::from_str(body).unwrap_or(Value::Null);
        let error = if parsed["error"].is_object() {
            &parsed["error"]
        } else {
            &parsed
        };
        let detail = error["message"]
            .as_str()
            .or_else(|| error["detail"].as_str())
            .unwrap_or_default();
        Self::new(
            Some(status),
            error["code"].as_str().and_then(plain_word),
            error["param"].as_str().and_then(plain_word),
            &scrubbed(detail, token),
            request_id,
        )
    }

    pub(crate) fn text(&self) -> String {
        match self {
            Self::Limit => LimitReached.to_string(),
            Self::Unavailable(text) | Self::Unauthorized(text) | Self::Other(text) => text.clone(),
        }
    }
}

const MAX_DETAIL_CHARS: usize = 400;

/// OpenAI's own words, without this request's token or any other secret this
/// device holds, and cut to a readable length.
pub(crate) fn scrubbed(detail: &str, token: &str) -> String {
    use crate::llm::redact::{bounded, redact_export_text};
    bounded(&redact_export_text(detail), Some(token), MAX_DETAIL_CHARS)
}

/// A code or a field name as OpenAI writes them, or nothing: a message must
/// not carry an echoed value under the name of a code.
pub(crate) fn plain_word(word: &str) -> Option<&str> {
    ((1..=80).contains(&word.len())
        && word.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"_.[]".contains(&byte)
        }))
    .then_some(word)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn http(status: u16, body: &str) -> Refusal {
        Refusal::from_http(status, body, Some("req_test-1"), "ACCESS-MARK")
    }

    #[test]
    fn the_code_decides_before_the_status() {
        assert_eq!(
            http(
                429,
                r#"{"error":{"code":"subscription_sharing_usage_limit_exceeded","message":"Try again in 5s"}}"#
            ),
            Refusal::Limit
        );
        assert_eq!(
            LimitReached.to_string(),
            "GlassWork has reached its ChatGPT limit."
        );
        for code in [
            "subscription_sharing_usage_unavailable",
            "subscription_sharing_user_unavailable",
        ] {
            assert!(matches!(
                http(503, &format!(r#"{{"error":{{"code":"{code}"}}}}"#)),
                Refusal::Unavailable(_)
            ));
        }
        // The admission check answers before a request is let in, with no code.
        assert!(matches!(
            http(503, r#"{"detail":"Direct routing is unavailable"}"#),
            Refusal::Unavailable(_)
        ));
        assert!(matches!(
            http(401, r#"{"detail":"Unauthorized"}"#),
            Refusal::Unauthorized(_)
        ));
    }

    #[test]
    fn every_other_code_is_plain_and_keeps_the_request_id() {
        for (status, code, words) in [
            (
                403,
                "subscription_sharing_user_not_eligible",
                "OpenAI does not let GlassWork use this account's ChatGPT plan",
            ),
            (
                400,
                "subscription_sharing_unsupported_capability",
                "does not offer part of this request",
            ),
            (
                403,
                "subscription_sharing_route_not_supported",
                "does not take this kind of request",
            ),
            (
                403,
                "chatpass_v2_scope_not_authorized",
                "does not allow plan use",
            ),
            (
                429,
                "rate_limit_exceeded",
                "refused this request on your ChatGPT plan",
            ),
        ] {
            let refusal = http(status, &format!(r#"{{"error":{{"code":"{code}"}}}}"#));
            let Refusal::Other(text) = &refusal else {
                panic!("{code} must not be retried: {refusal:?}");
            };
            assert!(text.contains(words), "{code}: {text}");
            assert!(text.contains(code), "{code}: {text}");
            assert!(text.contains("req_test-1"), "{code}: {text}");
        }
    }

    #[test]
    fn an_echoed_token_never_reaches_the_text() {
        for body in [
            r#"{"error":{"code":"ACCESS-MARK","param":"ACCESS-MARK","message":"bad token ACCESS-MARK"}}"#,
            r#"{"detail":"ACCESS-MARK"}"#,
            "<html>ACCESS-MARK</html>",
        ] {
            let text = http(400, body).text();
            assert!(!text.contains("ACCESS-MARK"), "{text}");
        }
    }
}
