//! The loopback address the browser returns to after a ChatGPT sign-in.
//!
//! One request ends the wait: the one for `/auth/callback`. Its `state` is
//! compared before anything else in it is believed, an error included, and a
//! wrong one always gets the same refusal. The page shown in the browser is a
//! fixed sentence, never text from the address.

use super::session::SignInError;
use super::wire;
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
    pub(super) async fn wait(self, state: &str) -> Result<Callback, SignInError> {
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
                    None => respond(stream, "404 Not Found", "Nothing here.").await,
                    Some(Ok(callback)) => {
                        respond(stream, "200 OK", "You can close this tab and return to GlassWork.").await;
                        return Ok(callback);
                    }
                    Some(Err(error)) => {
                        respond(stream, "400 Bad Request", "GlassWork did not sign in. You can close this tab.").await;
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

async fn respond(mut stream: TcpStream, status: &str, sentence: &str) {
    let body = format!(
        "<!doctype html><meta charset=\"utf-8\"><title>GlassWork</title><p style=\"font-family:system-ui;padding:2rem\">{sentence}</p>"
    );
    let answer = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    // The browser page is a courtesy: the sign-in does not depend on it.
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
}
