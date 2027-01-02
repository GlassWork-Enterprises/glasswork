//! The loopback address the browser returns to after a ChatGPT sign-in.
//!
//! One request ends the wait: the one for `/auth/callback`. Its `state` is
//! compared before anything else in it is believed, an error included, and a
//! wrong one always gets the same refusal. The browser then shows one of three
//! fixed pages ([`ReturnPage`]), never text from the address.

use super::session::SignInError;
use super::wire;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{timeout, Duration};

/// A browser may open a connection early and send nothing on it.
const READ_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_REQUEST_BYTES: usize = 16 * 1024;

/// No `Debug`: the code can be exchanged for tokens.
pub(super) struct Callback {
    pub(super) code: String,
    /// Always present after a first sign-in; may be left out later.
    pub(super) client_id: Option<String>,
}

/// The page that ends a sign-in in the browser. It carries GlassWork's name
/// and logo and none of OpenAI's: their terms and brand rules ask an app to use
/// its own name while a person signs in, and not to look like ChatGPT.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ReturnPage {
    SignedIn,
    /// Signed in, but the person did not let GlassWork use their plan.
    PlanOff,
    Failed,
}

const CHECK: &str = "M2.5 8.5 6 12 13.5 4";
const EXCLAMATION: &str = "M8 2.5v6.5M8 13.2v.1";

impl ReturnPage {
    /// White in every theme, so it reads on from OpenAI's pages before it.
    /// Self-contained: its policy lets it load nothing and run only the one
    /// line that takes the sign-in code out of the address bar.
    fn html(self) -> String {
        let (heading, detail, badge) = match self {
            Self::SignedIn => (
                "You’re signed in with ChatGPT",
                "GlassWork can now use your ChatGPT plan. You can close this tab and return to GlassWork.",
                CHECK,
            ),
            Self::PlanOff => (
                "ChatGPT connection succeeded",
                "Please turn on access inside the GlassWork app by going to Settings &gt; Models &gt; Turn on plan use.",
                EXCLAMATION,
            ),
            Self::Failed => (
                "Sign-in didn’t finish",
                "Nothing changed in GlassWork. Return to the app to see why and try again.",
                EXCLAMATION,
            ),
        };
        let template = include_str!("return_page.html");
        let script_hash = format!(
            "sha256-{}",
            STANDARD.encode(Sha256::digest(script_of(template).as_bytes()))
        );
        template
            .replace("{{script_hash}}", &script_hash)
            .replace("{{heading}}", heading)
            .replace("{{detail}}", detail)
            .replace("{{badge}}", badge)
            .replace(
                "{{icon}}",
                &STANDARD.encode(include_bytes!("../../icons/32x32.png")),
            )
            .replace(
                "{{logo}}",
                &STANDARD.encode(include_bytes!("../../icons/128x128.png")),
            )
    }
}

/// The text of the page's one script, which is one line so that a checkout
/// with Windows line endings hashes the same.
fn script_of(page: &str) -> &str {
    page.split_once("<script>")
        .and_then(|(_, rest)| rest.split_once("</script>"))
        .map_or("", |(script, _)| script)
}

/// The browser tab that came back. It waits for its page until the sign-in
/// is saved or refused, so it never claims one that failed after the return.
pub(super) struct ReturnTab(TcpStream);

impl ReturnTab {
    /// A courtesy: the sign-in does not depend on it.
    pub(super) async fn show(self, page: ReturnPage) {
        let status = match page {
            ReturnPage::Failed => "400 Bad Request",
            _ => "200 OK",
        };
        respond(self.0, status, "text/html", &page.html()).await;
    }
}

pub(super) struct Loopback {
    listener: TcpListener,
    port: u16,
}

impl Loopback {
    /// Open before the browser is, on a port the system picks.
    pub(super) async fn bind() -> Result<Self, SignInError> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|_| SignInError::NoLoopback)?;
        let port = listener
            .local_addr()
            .map_err(|_| SignInError::NoLoopback)?
            .port();
        Ok(Self { listener, port })
    }

    pub(super) fn redirect_uri(&self) -> String {
        format!("http://127.0.0.1:{}{}", self.port, wire::CALLBACK_PATH)
    }

    /// Wait for the browser. Each connection is read on its own task, so a
    /// silent one cannot hold up the real callback.
    pub(super) async fn wait(self, state: &str) -> Result<(Callback, ReturnTab), SignInError> {
        let (requests, mut arrived) = tokio::sync::mpsc::channel::<(String, TcpStream)>(8);
        let mut readers = tokio::task::JoinSet::new();
        loop {
            tokio::select! {
                accepted = self.listener.accept() => match accepted {
                    Ok((stream, _)) => {
                        let requests = requests.clone();
                        readers.spawn(async move {
                            if let Ok(Some(request)) = timeout(READ_TIMEOUT, read_target(stream)).await {
                                let _ = requests.send(request).await;
                            }
                        });
                    }
                    Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                },
                Some((target, stream)) = arrived.recv() => match judge(&target, state) {
                    None => respond(stream, "404 Not Found", "text/plain", "Nothing here.").await,
                    Some(Ok(callback)) => return Ok((callback, ReturnTab(stream))),
                    Some(Err(error)) => {
                        ReturnTab(stream).show(ReturnPage::Failed).await;
                        return Err(error);
                    }
                },
            }
        }
    }
}

/// The request target of a GET, or nothing for any other request.
async fn read_target(mut stream: TcpStream) -> Option<(String, TcpStream)> {
    let mut request = Vec::new();
    let mut chunk = [0_u8; 2048];
    while !request.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 || request.len() + read > MAX_REQUEST_BYTES {
            return None;
        }
        request.extend_from_slice(&chunk[..read]);
    }
    let head = String::from_utf8(request).ok()?;
    let mut line = head.lines().next()?.split_whitespace();
    (line.next() == Some("GET")).then_some(())?;
    Some((line.next()?.to_string(), stream))
}

/// `None` for a request that is not the callback (a favicon, say).
fn judge(target: &str, expected_state: &str) -> Option<Result<Callback, SignInError>> {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    if path != wire::CALLBACK_PATH {
        return None;
    }
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(query.as_bytes())
        .into_owned()
        .collect();
    // A repeated parameter has no one meaning, so it counts as missing.
    let only = |name: &str| {
        let mut values = pairs.iter().filter(|(key, _)| key == name);
        match (values.next(), values.next()) {
            (Some((_, value)), None) if !value.is_empty() => Some(value.clone()),
            _ => None,
        }
    };
    Some(if only("state").as_deref() != Some(expected_state) {
        Err(SignInError::StateMismatch)
    } else if pairs.iter().any(|(key, _)| key == "error") {
        Err(match only("error").as_deref() {
            Some("access_denied") => SignInError::Declined,
            code => SignInError::Refused(wire::known_auth_code(code.unwrap_or_default())),
        })
    } else if let Some(code) = only("code") {
        Ok(Callback {
            code,
            client_id: only("client_id"),
        })
    } else {
        Err(SignInError::Incomplete("no sign-in code"))
    })
}

async fn respond(mut stream: TcpStream, status: &str, content_type: &str, body: &str) {
    let answer = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = timeout(READ_TIMEOUT, async {
        let _ = stream.write_all(answer.as_bytes()).await;
        let _ = stream.shutdown().await;
    })
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn judged(target: &str) -> Option<Result<Callback, SignInError>> {
        judge(target, "right")
    }

    #[test]
    fn a_wrong_state_is_refused_before_an_error_or_a_code_is_read() {
        for query in [
            "code=c&client_id=id",
            "code=c&state=wrong",
            "code=c&state=",
            "code=c&state=right&state=right",
            "code=c&state=wrong&state=right",
            "error=access_denied",
            "error=access_denied&state=wrong",
        ] {
            assert!(
                matches!(
                    judged(&format!("/auth/callback?{query}")),
                    Some(Err(SignInError::StateMismatch))
                ),
                "{query}"
            );
        }
    }

    #[test]
    fn only_the_exact_path_is_the_callback() {
        for target in [
            "/favicon.ico",
            "/callback?state=right&code=c",
            "/",
            "/auth/callback/",
        ] {
            assert!(judged(target).is_none(), "{target}");
        }
    }

    #[test]
    fn a_genuine_callback_answers_with_its_code_or_its_error() {
        let Some(Ok(callback)) = judged("/auth/callback?code=a%2Bb&state=right&client_id=app_1")
        else {
            panic!("a genuine callback was refused");
        };
        assert_eq!(callback.code, "a+b");
        assert_eq!(callback.client_id.as_deref(), Some("app_1"));
        assert!(matches!(
            judged("/auth/callback?error=access_denied&state=right"),
            Some(Err(SignInError::Declined))
        ));
        // Text from the address never reaches the message.
        let Some(Err(error)) = judged("/auth/callback?error=%3Cb%3Ehello&state=right") else {
            panic!("an error callback was believed");
        };
        assert!(!error.to_string().contains("hello"), "{error}");
        assert!(matches!(
            judged("/auth/callback?state=right"),
            Some(Err(SignInError::Incomplete(_)))
        ));
    }

    #[test]
    fn every_return_page_is_complete_and_loads_nothing() {
        for page in [
            ReturnPage::SignedIn,
            ReturnPage::PlanOff,
            ReturnPage::Failed,
        ] {
            let html = page.html();
            assert!(!html.contains("{{"), "{page:?} has an unfilled place");
            assert!(!html.contains("://"), "{page:?} names an address");
            assert!(html.contains("default-src 'none'"), "{page:?}");
            // The policy names the one script, so the browser runs it.
            assert_eq!(html.matches("<script").count(), 1);
            let script = script_of(&html);
            assert!(script.contains("history.replaceState"), "{script}");
            assert!(!script.contains('\n'), "{script}");
            let hash = STANDARD.encode(Sha256::digest(script.as_bytes()));
            assert!(html.contains(&format!("script-src 'sha256-{hash}'")));
        }
    }
}
