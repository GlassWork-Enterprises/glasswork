//! Connect OpenRouter against a fake OpenRouter on this machine.

use super::{ConnectError, Endpoints, OpenRouter, CALLBACK_PATH};
use crate::crash_report::{
    subscriber, CrashReporter, FrontendCrashReport, FrontendErrorSource, LogFile,
};
use crate::llm::redact::redact_export_text;
use crate::llm::test_http::{refused_address, response, serve};
use crate::llm::{ChatClient, LlmManager, Message, ModelTarget};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{mpsc, Arc};

/// A key with no vendor shape, so only its stored value can give it away.
const KEY: &str = "GWMARK-GWMARK-GWMARK-GWMARK";
const CODE: &str = "GWCODEMARK-abc-123";

/// What was saved, newest last.
type Saved = Arc<parking_lot::Mutex<Vec<String>>>;

/// GlassWork's side, whose key requests go to `address`.
fn glasswork(address: impl std::fmt::Display) -> (Arc<OpenRouter>, Saved) {
    let saved = Saved::default();
    let store = saved.clone();
    let openrouter = OpenRouter::new(
        Endpoints {
            approve: "https://openrouter.test/auth".into(),
            exchange: format!("http://{address}/api/v1/auth/keys"),
        },
        Arc::new(move |key| {
            store.lock().push(key.to_string());
            Ok(())
        }),
    );
    (Arc::new(openrouter), saved)
}

fn json(status: &str, body: &str) -> Vec<u8> {
    response(
        status,
        &[("Content-Type", "application/json")],
        body.as_bytes(),
    )
}

fn issued() -> Vec<u8> {
    json(
        "200 OK",
        &format!(r#"{{"key":"{KEY}","user_id":"user_1"}}"#),
    )
}

/// The query of the address the browser was sent to.
type Asked = HashMap<String, String>;

/// The person's browser. It returns to GlassWork with what `back` makes of
/// the query it was sent with, and hands over that query, then the page.
fn browser(
    back: impl Fn(&Asked) -> String + Send,
) -> (
    impl FnOnce(&str) -> Result<(), ConnectError> + Send,
    mpsc::Receiver<Asked>,
    mpsc::Receiver<String>,
) {
    let (tell_asked, asked) = mpsc::channel();
    let (tell_page, page) = mpsc::channel();
    let open = move |address: &str| {
        let address = url::Url::parse(address).unwrap();
        assert_eq!(address.path(), "/auth");
        let query: Asked = address.query_pairs().into_owned().collect();
        let callback = url::Url::parse(&query["callback_url"]).unwrap();
        let host = callback.socket_addrs(|| None).unwrap()[0];
        let target = format!("{}?{}", callback.path(), back(&query));
        tell_asked.send(query).unwrap();
        std::thread::spawn(move || {
            // A browser opens a spare connection, and asks for an icon.
            let _spare = TcpStream::connect(host).unwrap();
            get(host, "/favicon.ico");
            let _ = tell_page.send(get(host, &target));
        });
        Ok(())
    };
    (open, asked, page)
}

fn get(host: std::net::SocketAddr, target: &str) -> String {
    let mut socket = TcpStream::connect(host).unwrap();
    write!(socket, "GET {target} HTTP/1.1\r\nHost: {host}\r\n\r\n").unwrap();
    let mut answer = String::new();
    let _ = socket.read_to_string(&mut answer);
    answer
}

fn approve(asked: &Asked) -> String {
    format!("code={CODE}&state={}", asked["state"])
}

#[tokio::test]
async fn an_approval_saves_the_key_openrouter_sent() {
    let (address, requests) = serve(vec![issued(), issued()]);
    let (openrouter, saved) = glasswork(address);
    let (open, asked, page) = browser(approve);
    openrouter.connect(open).await.unwrap();
    assert_eq!(*saved.lock(), [KEY]);

    let asked = asked.recv().unwrap();
    assert_eq!(asked["key_label"], "GlassWork");
    assert_eq!(asked["code_challenge_method"], "S256");
    let callback = &asked["callback_url"];
    assert!(callback.starts_with("http://127.0.0.1:"), "{callback}");
    assert!(callback.ends_with(CALLBACK_PATH), "{callback}");

    // The code goes to OpenRouter with the verifier its challenge was made from.
    let request = requests.recv().unwrap();
    assert!(request.starts_with("POST /api/v1/auth/keys "), "{request}");
    let (_, body) = request.split_once("\r\n\r\n").unwrap();
    let body: serde_json::Value = serde_json::from_str(body).unwrap();
    assert_eq!(body["code"], CODE);
    assert_eq!(body["code_challenge_method"], "S256");
    let verifier = body["code_verifier"].as_str().unwrap();
    assert_eq!(
        asked["code_challenge"],
        URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
    );
    assert!(!asked.values().any(|value| value == verifier));

    let page = page.recv().unwrap();
    assert!(page.starts_with("HTTP/1.1 200"), "{page}");
    assert!(page.contains("<h1>OpenRouter is connected</h1>"), "{page}");
    assert!(!page.contains(KEY) && !page.contains(CODE), "{page}");

    // Nothing is used twice.
    let (open, again, _page) = browser(approve);
    openrouter.connect(open).await.unwrap();
    let again = again.recv().unwrap();
    for fresh in ["state", "code_challenge"] {
        assert_ne!(again[fresh], asked[fresh], "{fresh}");
    }
}

#[tokio::test]
async fn an_answer_that_is_no_approval_saves_nothing_and_asks_for_no_key() {
    type Back = fn(&Asked) -> String;
    let answers: [(Back, ConnectError); 8] = [
        // Deny, as the guide describes it: no state.
        (|_| String::new(), ConnectError::NotApproved),
        (|_| "error=access_denied".into(), ConnectError::NotApproved),
        (|_| format!("code={CODE}"), ConnectError::NotApproved),
        (
            |_| format!("code={CODE}&state=wrong"),
            ConnectError::StateMismatch,
        ),
        (
            |_| format!("code={CODE}&state="),
            ConnectError::StateMismatch,
        ),
        (
            |asked| format!("code={CODE}&state=wrong&state={}", asked["state"]),
            ConnectError::StateMismatch,
        ),
        (
            |asked| format!("state={}", asked["state"]),
            ConnectError::Incomplete("no code"),
        ),
        (
            |asked| format!("code=a&code=b&state={}", asked["state"]),
            ConnectError::Incomplete("no code"),
        ),
    ];
    for (back, expected) in answers {
        // A request for a key here would end as `Unreachable`.
        let (openrouter, saved) = glasswork(refused_address());
        let (open, _asked, page) = browser(back);
        assert_eq!(openrouter.connect(open).await.unwrap_err(), expected);
        assert!(saved.lock().is_empty());
        let page = page.recv().unwrap();
        assert!(page.starts_with("HTTP/1.1 400"), "{page}");
        assert!(
            page.contains("<h1>OpenRouter isn’t connected</h1>"),
            "{page}"
        );
    }
}

#[tokio::test]
async fn a_refused_exchange_saves_nothing_and_says_why() {
    let error = |status: &str, message: &str| {
        json(
            status,
            &format!(r#"{{"error":{{"code":1,"message":"{message} {KEY}"}}}}"#),
        )
    };
    for (answer, expected) in [
        (
            error("403 Forbidden", "Authorization code expired"),
            ConnectError::Expired,
        ),
        (
            error("400 Bad Request", "Invalid code_challenge_method"),
            ConnectError::Refused(400),
        ),
        (
            response(
                "307 Temporary Redirect",
                &[("Location", "http://elsewhere.test/")],
                b"",
            ),
            ConnectError::Refused(307),
        ),
        (json("200 OK", "{}"), ConnectError::Incomplete("no key")),
        (
            json("200 OK", r#"{"key":" "}"#),
            ConnectError::Incomplete("no key"),
        ),
        (json("200 OK", "<html>"), ConnectError::Incomplete("no key")),
    ] {
        let (address, _requests) = serve(vec![answer]);
        let (openrouter, saved) = glasswork(address);
        let (open, _asked, page) = browser(approve);
        let ended = openrouter.connect(open).await.unwrap_err();
        assert_eq!(ended, expected);
        assert!(!ended.to_string().contains(KEY), "{ended}");
        assert!(saved.lock().is_empty());
        assert!(page
            .recv()
            .unwrap()
            .contains("<h1>OpenRouter isn’t connected</h1>"));
    }

    let (openrouter, saved) = glasswork(refused_address());
    let (open, _asked, _page) = browser(approve);
    assert_eq!(
        openrouter.connect(open).await.unwrap_err(),
        ConnectError::Unreachable
    );
    assert!(saved.lock().is_empty());
}

#[tokio::test]
async fn cancel_and_a_newer_attempt_both_end_the_wait() {
    let (address, _requests) = serve(vec![issued()]);
    let (openrouter, saved) = glasswork(address);
    // A browser the person never comes back from.
    let wait = || {
        let openrouter = openrouter.clone();
        let (opened, open) = tokio::sync::oneshot::channel();
        let ended = tokio::spawn(async move {
            openrouter
                .connect(|_| {
                    let _ = opened.send(());
                    Ok(())
                })
                .await
        });
        (open, ended)
    };

    let (open, ended) = wait();
    open.await.unwrap();
    openrouter.cancel();
    assert_eq!(ended.await.unwrap().unwrap_err(), ConnectError::Cancelled);

    let (open, ended) = wait();
    open.await.unwrap();
    let (browser, _asked, _page) = browser(approve);
    openrouter.connect(browser).await.unwrap();
    assert_eq!(ended.await.unwrap().unwrap_err(), ConnectError::Cancelled);
    assert_eq!(*saved.lock(), [KEY], "only the attempt that was approved");
    // Nothing waits any more, so this ends nothing.
    openrouter.cancel();
    assert!(openrouter.waiting.lock().is_none());
}

#[tokio::test(start_paused = true)]
async fn the_wait_ends_by_itself_after_five_minutes() {
    let (openrouter, saved) = glasswork(refused_address());
    let started = tokio::time::Instant::now();
    assert_eq!(
        openrouter.connect(|_| Ok(())).await.unwrap_err(),
        ConnectError::TimedOut
    );
    assert_eq!(started.elapsed().as_secs(), 5 * 60);
    assert!(saved.lock().is_empty());
}

#[tokio::test]
async fn a_browser_that_will_not_open_ends_the_attempt() {
    let (openrouter, saved) = glasswork(refused_address());
    assert_eq!(
        openrouter
            .connect(|_| Err(ConnectError::NoBrowser))
            .await
            .unwrap_err(),
        ConnectError::NoBrowser
    );
    assert!(saved.lock().is_empty());
}

#[tokio::test]
async fn a_key_that_cannot_be_saved_is_reported_without_it() {
    let (address, _requests) = serve(vec![issued()]);
    let openrouter = OpenRouter::new(
        Endpoints {
            approve: "https://openrouter.test/auth".into(),
            exchange: format!("http://{address}/"),
        },
        Arc::new(|_| Err("The vault is locked.".into())),
    );
    let (open, _asked, page) = browser(approve);
    let ended = openrouter.connect(open).await.unwrap_err().to_string();
    assert!(ended.ends_with("The vault is locked."), "{ended}");
    assert!(ended.contains("delete that key"), "{ended}");
    assert!(!ended.contains(KEY), "{ended}");
    assert!(page
        .recv()
        .unwrap()
        .contains("<h1>OpenRouter isn’t connected</h1>"));
}

/// The key OpenRouter sent is the one a run sends back, and it reaches no
/// log, export or crash report, even when OpenRouter repeats it in a refusal.
#[tokio::test]
async fn a_run_uses_the_key_and_nothing_that_leaves_the_computer_holds_it() {
    let folder = tempfile::tempdir().unwrap();
    let log = LogFile::default();
    let reporter = CrashReporter::start(folder.path().into(), "9.9.9", None, &log).unwrap();
    let _logged = tracing::subscriber::set_default(subscriber("trace", std::io::sink, &log));

    let (address, _requests) = serve(vec![issued()]);
    let (openrouter, saved) = glasswork(address);
    let (open, _asked, _page) = browser(approve);
    openrouter.connect(open).await.unwrap();
    let key = saved.lock()[0].clone();

    let (address, requests) = serve(vec![
        json(
            "200 OK",
            r#"{"model":"test/model","choices":[{"message":{"role":"assistant","content":"Hello"}}]}"#,
        ),
        json(
            "401 Unauthorized",
            &format!(r#"{{"error":{{"code":401,"message":"No such key: {KEY}"}}}}"#),
        ),
    ]);
    let base = format!("http://{address}/api/v1");
    let target = ModelTarget::new("openrouter", "test/model", Some(&key), Some(&base));
    let client = LlmManager::new();
    let run = || ChatClient::chat(&client, target, vec![Message::user("Hi")], None);
    assert_eq!(run().await.unwrap().content, "Hello");
    let request = requests.recv().unwrap();
    assert!(
        request.contains(&format!("Bearer {KEY}")),
        "the run sent another key"
    );

    let failure = run().await.unwrap_err().to_string();
    tracing::warn!("run failed: {failure} {KEY}");
    reporter
        .record_frontend(&FrontendCrashReport {
            source: FrontendErrorSource::Error,
            message: format!("{failure} {KEY}"),
            stack: Some(KEY.into()),
            component_stack: None,
        })
        .unwrap();
    assert!(!redact_export_text(KEY).contains(KEY));

    let mut files = 0;
    let mut folders = vec![folder.path().to_path_buf()];
    while let Some(next) = folders.pop() {
        for entry in std::fs::read_dir(next).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
                continue;
            }
            files += 1;
            let text = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
            assert!(!text.contains(KEY), "{} holds the key", path.display());
            assert!(!text.contains(CODE), "{} holds the code", path.display());
        }
    }
    assert!(files >= 2, "the log and the crash report were written");
}
