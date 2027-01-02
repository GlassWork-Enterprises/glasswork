//! The address on this computer that a browser returns to at the end of a
//! sign-in, and the page that ends it there.
//!
//! What a genuine return looks like belongs to each sign-in
//! (`chatgpt::callback`, `openrouter`). Here are the parts they share: one
//! request ends the wait, and the browser is shown one of the sign-in's own
//! fixed pages, never text from the address.

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{timeout, Duration};

/// A browser may open a connection early and send nothing on it.
const READ_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_REQUEST_BYTES: usize = 16 * 1024;

#[derive(Clone, Copy, Debug)]
pub(crate) enum Badge {
    Check,
    Exclamation,
}

/// The page that ends a sign-in in the browser. It carries GlassWork's name
/// and logo, and none of the service's.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Page {
    /// Text for HTML as it stands: fixed words, so nothing is escaped.
    pub(crate) heading: &'static str,
    pub(crate) detail: &'static str,
    pub(crate) badge: Badge,
    pub(crate) failed: bool,
}

impl Page {
    /// White in every theme, so it reads on from the service's pages before
    /// it. Self-contained: its policy lets it load nothing and run only the
    /// one line that takes the sign-in code out of the address bar.
    pub(crate) fn html(self) -> String {
        let badge = match self.badge {
            Badge::Check => "M2.5 8.5 6 12 13.5 4",
            Badge::Exclamation => "M8 2.5v6.5M8 13.2v.1",
        };
        let template = include_str!("chatgpt/return_page.html");
        let script_hash = format!(
            "sha256-{}",
            STANDARD.encode(Sha256::digest(script_of(template).as_bytes()))
        );
        template
            .replace("{{script_hash}}", &script_hash)
            .replace("{{heading}}", self.heading)
            .replace("{{detail}}", self.detail)
            .replace("{{badge}}", badge)
            .replace(
                "{{icon}}",
                &STANDARD.encode(include_bytes!("../icons/32x32.png")),
            )
            .replace(
                "{{logo}}",
                &STANDARD.encode(include_bytes!("../icons/128x128.png")),
            )
    }
}

/// The text of the page's one script, which is one line so that a checkout
/// with Windows line endings hashes the same.
pub(crate) fn script_of(page: &str) -> &str {
    page.split_once("<script>")
        .and_then(|(_, rest)| rest.split_once("</script>"))
        .map_or("", |(script, _)| script)
}

/// The browser tab that came back. It waits for its page until the sign-in
/// is saved or refused, so it never claims one that failed after the return.
pub(crate) struct ReturnTab(TcpStream);

impl ReturnTab {
    /// A courtesy: the sign-in does not depend on it.
    pub(crate) async fn show(self, page: impl Into<Page>) {
        let page = page.into();
        let status = if page.failed {
            "400 Bad Request"
        } else {
            "200 OK"
        };
        respond(self.0, status, "text/html", &page.html()).await;
    }
}

/// The query of a return. A repeated parameter has no one meaning, so it
/// counts as missing.
pub(crate) struct Query(Vec<(String, String)>);

impl Query {
    /// `None` when the request is not for `path` (a favicon, say).
    pub(crate) fn of(target: &str, path: &str) -> Option<Self> {
        let (asked, query) = target.split_once('?').unwrap_or((target, ""));
        (asked == path).then(|| {
            Self(
                url::form_urlencoded::parse(query.as_bytes())
                    .into_owned()
                    .collect(),
            )
        })
    }

    pub(crate) fn only(&self, name: &str) -> Option<&str> {
        let mut values = self.0.iter().filter(|(key, _)| key == name);
        match (values.next(), values.next()) {
            (Some((_, value)), None) if !value.is_empty() => Some(value),
            _ => None,
        }
    }

    pub(crate) fn has(&self, name: &str) -> bool {
        self.0.iter().any(|(key, _)| key == name)
    }
}

pub(crate) struct Loopback {
    listener: TcpListener,
    port: u16,
}

impl Loopback {
    /// Open before the browser is, on a port the system picks.
    pub(crate) async fn bind() -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        Ok(Self { listener, port })
    }

    pub(crate) fn address(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    /// Wait for the browser. `judge` reads each request's target and answers
    /// `None` for one that is not the return; a refused return ends the wait
    /// on the `failed` page. Each connection is read on its own task, so a
    /// silent one cannot hold up the real return.
    pub(crate) async fn wait<T, E>(
        self,
        failed: impl Into<Page>,
        judge: impl Fn(&str) -> Option<Result<T, E>>,
    ) -> Result<(T, ReturnTab), E> {
        let failed = failed.into();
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
                Some((target, stream)) = arrived.recv() => match judge(&target) {
                    None => respond(stream, "404 Not Found", "text/plain", "Nothing here.").await,
                    Some(Ok(answer)) => return Ok((answer, ReturnTab(stream))),
                    Some(Err(error)) => {
                        ReturnTab(stream).show(failed).await;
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
