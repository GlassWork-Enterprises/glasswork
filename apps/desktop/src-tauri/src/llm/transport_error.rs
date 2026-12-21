//! Bounded, credential-safe transport diagnostics for provider failures,
//! and the one rule for resending a chat request that never reached its
//! provider.
use super::openai_compat::{OpenAiCompatibleAdapter, MAX_CHAT_ATTEMPTS};
use super::traits::StreamDelta;
use std::error::Error;
use std::time::Duration;

const MAX_CAUSES: usize = 6;
const MAX_CAUSE_CHARS: usize = 320;

/// How long a chat request may spend reaching its provider (DNS, TCP and
/// TLS). Without it a hung connect was bounded only by the loop's 240 s
/// stall clock, and not at all for Ollama, which that clock exempts.
const CHAT_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// The one constructor for a provider chat `Client`: a connect timeout and
/// NO total or read timeout. Never add `.timeout()` here or on a chat
/// request: it would cut off a plain answer the provider is still
/// generating and billing.
pub(super) fn chat_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(CHAT_CONNECT_TIMEOUT)
        .build()
        .expect("the HTTP client's TLS backend must initialise")
}

/// Bounded-spend requests authorize one exact standard origin. Redirects
/// are refused rather than forwarding a charged request to another target.
pub(super) fn budgeted_chat_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(CHAT_CONNECT_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("the HTTP client's TLS backend must initialise")
}

/// True when a failed `.send()` never reached the provider: DNS, TCP or TLS
/// failed inside the connector. The connect timeout is one of these:
/// reqwest reports it as a connect error. Nothing was generated or billed,
/// so resending is safe. Every other failure can come after the provider
/// read the request, when a plain request's provider may already have
/// generated (and billed) the whole answer, so it is never resent:
/// `is_request()`, and a bare `is_timeout()`, which reqwest also reports
/// for an OS read timeout, such as its default 15 s TCP keepalive giving up
/// on a connection that died mid-generation.
pub(super) fn is_pre_response(error: &reqwest::Error) -> bool {
    error.is_connect()
}

/// Decide a failed `.send()` inside an adapter's attempt loop, which shares
/// its budget with the loop's HTTP-status retries. A pre-response failure
/// with sends left is announced as [`StreamDelta::ProviderRetry`], waits the
/// shared 1/3/7 s backoff, and returns `Ok`: the caller sends again. Any
/// other failure, or a spent budget, returns the described error. The wait
/// stays inside the caller's future, so Stop still cancels it.
pub(super) async fn wait_before_resend(
    provider: &str,
    operation: &str,
    error: reqwest::Error,
    attempt: &mut u8,
    api_key: Option<&str>,
    on_delta: &mut (dyn for<'a> FnMut(StreamDelta<'a>) + Send),
) -> Result<(), String> {
    let resendable = is_pre_response(&error);
    let detail = describe(provider, operation, error, api_key);
    if !resendable || *attempt + 1 >= MAX_CHAT_ATTEMPTS {
        return Err(detail);
    }
    // No provider hint: the fixed schedule stays under the automatic cap.
    let (Ok(delay) | Err(delay)) = OpenAiCompatibleAdapter::retry_delay(*attempt, None, None);
    let notice = format!(
        "{provider} could not be reached — waiting {:.3} seconds before retry {}/{MAX_CHAT_ATTEMPTS}. Stop remains available.",
        delay.as_secs_f64(),
        *attempt + 2,
    );
    tracing::warn!("{notice} ({detail})");
    on_delta(StreamDelta::ProviderRetry(&notice));
    tokio::time::sleep(delay).await;
    *attempt += 1;
    Ok(())
}

pub(super) fn describe(
    provider: &str,
    operation: &str,
    error: reqwest::Error,
    api_key: Option<&str>,
) -> String {
    let kind = if error.is_timeout() {
        "timeout"
    } else if error.is_connect() {
        "connection"
    } else if error.is_decode() {
        "decode"
    } else if error.is_body() {
        "body"
    } else if error.is_builder() {
        "request construction"
    } else {
        "transport"
    };
    // Request URLs can carry credentials or query-string tokens. The provider
    // and operation identify the failing boundary without retaining that URL.
    let error = error.without_url();
    format!(
        "{provider} {operation} failed ({kind}): {}",
        safe_chain(&error, api_key)
    )
}

/// True when `message` carries a [`describe`] report of a request that got
/// no answer: the connection failed, or it timed out. The key check
/// (`llm::key_check`) reads it so an offline user is told "could not reach",
/// not that the key is wrong.
pub(super) fn names_unanswered_request(message: &str) -> bool {
    message.contains(" failed (connection): ") || message.contains(" failed (timeout): ")
}

fn safe_chain(error: &(dyn Error + 'static), api_key: Option<&str>) -> String {
    let mut causes = Vec::new();
    let mut current = Some(error);
    for _ in 0..MAX_CAUSES {
        let Some(error) = current else {
            break;
        };
        let bounded = super::redact::bounded(&error.to_string(), api_key, MAX_CAUSE_CHARS);
        if causes.last() != Some(&bounded) {
            causes.push(bounded);
        }
        current = error.source();
    }
    causes.join("; caused by: ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt;

    #[derive(Debug)]
    struct Cause(&'static str, Option<Box<Cause>>);
    impl fmt::Display for Cause {
        fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str(self.0)
        }
    }
    impl Error for Cause {
        fn source(&self) -> Option<&(dyn Error + 'static)> {
            self.1.as_deref().map(|cause| cause as &dyn Error)
        }
    }

    #[test]
    fn transport_chain_preserves_cause_and_scrubs_credentials_before_bounding() {
        let cause = Cause("request failed API_KEY=UPPERCASE_REAL_KEY", Some(Box::new(Cause(
            "TLS connection reset through https://user:password@proxy.test; Authorization: Bearer abcdef123456789; sk-proj-abcdefghijklmnopqrstuvwx",
            None,
        ))));
        let summary = safe_chain(&cause, Some("UPPERCASE_REAL_KEY"));
        assert!(summary.contains("TLS connection reset"));
        for secret in [
            "UPPERCASE_REAL_KEY",
            "user:password",
            "abcdef123456789",
            "sk-proj-",
        ] {
            assert!(!summary.contains(secret), "leaked {secret}");
        }
        let long = Cause("é".repeat(MAX_CAUSE_CHARS + 20).leak(), None);
        let bounded = safe_chain(&long, None);
        assert_eq!(bounded.chars().count(), MAX_CAUSE_CHARS + 1);
        assert!(bounded.ends_with('…'));
    }

    /// 3D-1: only a failure inside the connector is resendable. A TLS
    /// handshake nobody answers ends in the connect timeout, a connect
    /// error; a server that read the request and hung up, or a timeout that
    /// fired after it read the request, may have generated (and billed) the
    /// answer, so neither is pre-response.
    #[tokio::test]
    async fn only_connect_failures_and_connect_timeouts_are_pre_response() {
        let refused = chat_client()
            .post(format!(
                "http://{}/v1/chat/completions",
                super::super::test_http::refused_address()
            ))
            .send()
            .await
            .unwrap_err();
        assert!(refused.is_connect(), "{refused:?}");
        assert!(is_pre_response(&refused));

        // TCP connects (the kernel's backlog accepts it) but the TLS
        // handshake never completes: the same builder as `chat_client`,
        // with a short connect timeout.
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let hung = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_millis(200))
            .build()
            .unwrap()
            .post(format!(
                "https://{}/v1/chat/completions",
                silent.local_addr().unwrap()
            ))
            .send()
            .await
            .unwrap_err();
        assert!(hung.is_timeout() && hung.is_connect(), "{hung:?}");
        assert!(is_pre_response(&hung));

        // A provider that read the request and is still generating. A
        // timeout here (a total one, or the OS giving up on a dead
        // connection, which reqwest also reports as a timeout) came after
        // the request arrived. Mutation-checked: `|| is_timeout()` in the
        // predicate turns this red.
        let generating = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = generating.local_addr().unwrap();
        let (read, request_read) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (mut socket, _) = generating.accept().unwrap();
            let mut buffer = [0_u8; 1024];
            let _ = read.send(std::io::Read::read(&mut socket, &mut buffer).unwrap_or(0));
            std::thread::sleep(Duration::from_secs(2));
        });
        let timed_out = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_millis(300))
            .build()
            .unwrap()
            .post(format!("http://{address}/v1/chat/completions"))
            .body("{}")
            .send()
            .await
            .unwrap_err();
        assert!(request_read.recv().unwrap() > 0, "the provider read it");
        assert!(
            timed_out.is_timeout() && !timed_out.is_connect(),
            "{timed_out:?}"
        );
        assert!(!is_pre_response(&timed_out), "{timed_out:?}");

        let (address, requests) = super::super::test_http::serve(vec![Vec::new()]);
        let dropped = chat_client()
            .post(format!("http://{address}/v1/chat/completions"))
            .body("{}")
            .send()
            .await
            .unwrap_err();
        requests.recv().expect("the provider read the request");
        assert!(!is_pre_response(&dropped), "{dropped:?}");
    }

    /// A spent budget, or a failure after the provider read the request,
    /// returns the described error at once: no wait, no announcement, no
    /// extra send.
    #[tokio::test]
    async fn a_spent_budget_or_a_read_request_is_never_resent() {
        let refused = chat_client()
            .post(format!(
                "http://{}/v1/chat/completions",
                super::super::test_http::refused_address()
            ))
            .send()
            .await
            .unwrap_err();
        let mut attempt = MAX_CHAT_ATTEMPTS - 1;
        let error = wait_before_resend(
            "Test",
            "chat request",
            refused,
            &mut attempt,
            None,
            &mut |_| panic!("a spent budget announces no retry"),
        )
        .await
        .unwrap_err();
        assert!(
            error.starts_with("Test chat request failed (connection)"),
            "{error}"
        );
        assert_eq!(attempt, MAX_CHAT_ATTEMPTS - 1);

        let (address, _requests) = super::super::test_http::serve(vec![Vec::new()]);
        let dropped = chat_client()
            .post(format!("http://{address}/v1/chat/completions"))
            .body("{}")
            .send()
            .await
            .unwrap_err();
        let mut attempt = 0;
        wait_before_resend(
            "Test",
            "chat request",
            dropped,
            &mut attempt,
            None,
            &mut |_| panic!("a request the provider read is never resent"),
        )
        .await
        .unwrap_err();
        assert_eq!(attempt, 0);
    }

    #[tokio::test]
    async fn refused_local_connection_reports_underlying_cause_without_request_url() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let error = reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(2))
            .build()
            .unwrap()
            .get(format!("http://{address}/responses?secret=short"))
            .send()
            .await
            .unwrap_err();
        let summary = describe("Test", "Responses request", error, None);
        assert!(summary.contains("connection"), "{summary}");
        assert!(summary.contains("caused by"), "{summary}");
        assert!(!summary.contains("secret="), "{summary}");
    }

    /// The reader agrees with the writer: what `describe` says about a
    /// refused connect is what `names_unanswered_request` recognises, and a
    /// provider's own rejection is not mistaken for one.
    #[tokio::test]
    async fn an_unanswered_request_is_named_from_its_description() {
        let refused = chat_client()
            .post(format!(
                "http://{}/v1/chat/completions",
                super::super::test_http::refused_address()
            ))
            .send()
            .await
            .unwrap_err();
        let summary = describe("OpenAI", "chat request", refused, None);
        assert!(names_unanswered_request(&summary), "{summary}");
        assert!(!names_unanswered_request(
            "OpenAI API error: Incorrect API key provided. The provider rejected access."
        ));
    }
}
