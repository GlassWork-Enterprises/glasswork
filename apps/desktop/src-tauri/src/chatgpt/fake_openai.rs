//! A fake OpenAI on this machine: the sign-in server, the plan's API, and the
//! browser between them. It checks what GlassWork sends as strictly as the
//! guide describes, and rotates the refresh token at each use.
//!
//! The RSA keys in `fixtures/chatgpt/` were made for these tests and sign
//! nothing else.

use super::session::{Session, SignInError};
use super::store::{Account, Store};
use super::wire::{Endpoints, ISSUER};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Every token and code the fake issues starts with this, so a leak is found
/// by one search.
pub(crate) const MARK: &str = "GWTOKENMARK";
pub(crate) const NOW: i64 = 1_800_000_000;
pub(crate) const PLAN_SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";

/// An answer that never comes: the socket stays open and silent.
const SILENCE: &[u8] = b"silence";

const OWN_KEY: &[u8] = include_bytes!("../../fixtures/chatgpt/fake_openai_rsa.pk8");
const STRANGER_KEY: &[u8] = include_bytes!("../../fixtures/chatgpt/stranger_rsa.pk8");
/// The modulus of `OWN_KEY`, as its JWK spells it.
const OWN_MODULUS: &str = "v7wOZWyzUi8llLqyVldZuY4lMB9UGoYHqWSgXbTpK9NaLWfYg0x-lwIhuZQzYdIvDsyTCWX5-JCu-p_imurSTGMqcyyB_M8pGtnqraoCBK2PA9YNNZCbMz8Aq16OcbBRMfDwAWO2b7QhotggnqGmNUPDXrib2EvEmYxhPtbR196Xf0koF5dkhLt8_GHkvNg8oZlx0Wwi-xsJBZf5NodnqD4XxhaUy_nBdaccpfyySrRlca_t9kkplvdaoPiN-9o04xD3enWKwjwsgGBXmL8W0KdfaVTxnG0YNmmzNTNouYx5NBqOHyYPbjMJd5973d8VD1hhyej6rep2qlr0BifDUw";

pub(crate) struct Request {
    pub(crate) method: String,
    pub(crate) path: String,
    pub(crate) head: String,
    pub(crate) body: String,
}

impl Request {
    pub(crate) fn json(&self) -> Value {
        serde_json::from_str(&self.body).expect("the request body is JSON")
    }

    fn form(&self) -> HashMap<String, String> {
        url::form_urlencoded::parse(self.body.as_bytes())
            .into_owned()
            .collect()
    }

    pub(crate) fn bearer(&self) -> Option<&str> {
        self.head
            .lines()
            .find_map(|line| line.strip_prefix("authorization: Bearer "))
    }
}

/// How the fake behaves. A test changes one thing.
pub(crate) struct Behavior {
    pub(crate) client_id: String,
    /// Changes to the ID token's claims, merged over the genuine ones.
    pub(crate) claims: Value,
    pub(crate) signed_by_stranger: bool,
    pub(crate) scopes: String,
    pub(crate) expires_in: i64,
    /// Answer refreshes with this status and code.
    pub(crate) refresh_error: Option<(u16, &'static str)>,
    pub(crate) revoke_status: u16,
    pub(crate) models: (u16, Value),
    /// Send every request on to this server, method and body included.
    pub(crate) redirect: Option<String>,
}

impl Default for Behavior {
    fn default() -> Self {
        Self {
            client_id: "app_issued".into(),
            claims: json!({}),
            signed_by_stranger: false,
            scopes: PLAN_SCOPES.into(),
            expires_in: 3_600,
            refresh_error: None,
            revoke_status: 200,
            models: (
                200,
                json!({"models": [
                    {"slug": "gpt-6-sol", "display_name": "GPT-6 Sol", "visibility": "list"},
                    {"slug": "internal", "display_name": "Internal", "visibility": "hide"},
                    {"slug": "gpt-6-luna", "display_name": "GPT-6 Luna", "visibility": "list"},
                ]}),
            ),
            redirect: None,
        }
    }
}

#[derive(Default)]
struct Issued {
    /// From the authorize address of the sign-in in progress.
    authorize: HashMap<String, String>,
    serial: u32,
    access: Vec<String>,
    refresh: String,
}

pub(crate) struct FakeOpenAi {
    pub(crate) origin: String,
    pub(crate) behavior: Mutex<Behavior>,
    requests: Mutex<Vec<Request>>,
    /// Raw answers for `/v1/responses`, in order.
    answers: Mutex<VecDeque<Vec<u8>>>,
    issued: Mutex<Issued>,
    /// The page the browser was left with, once it has one.
    shown: Arc<Mutex<Option<String>>>,
    /// What happened, in order: requests here and saves in [`MemoryStore`].
    pub(crate) journal: Arc<Mutex<Vec<String>>>,
}

/// What the person's browser brings back.
#[derive(Default)]
pub(crate) struct Reply {
    pub(crate) state: Option<&'static str>,
    /// `Some(None)` leaves the client id out.
    pub(crate) client_id: Option<Option<&'static str>>,
    pub(crate) error: Option<&'static str>,
}

impl FakeOpenAi {
    pub(crate) fn start() -> Arc<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let fake = Arc::new(Self {
            origin: format!("http://{}", listener.local_addr().unwrap()),
            behavior: Mutex::default(),
            requests: Mutex::default(),
            answers: Mutex::default(),
            issued: Mutex::default(),
            shown: Arc::default(),
            journal: Arc::default(),
        });
        let server = Arc::downgrade(&fake);
        std::thread::spawn(move || {
            for socket in listener.incoming().flatten() {
                let Some(fake) = server.upgrade() else { return };
                std::thread::spawn(move || fake.serve(socket));
            }
        });
        fake
    }

    pub(crate) fn endpoints(&self) -> Endpoints {
        Endpoints {
            auth: self.origin.clone(),
            api: format!("{}/v1", self.origin),
        }
    }

    pub(crate) fn answer(&self, raw: Vec<u8>) {
        self.answers.lock().push_back(raw);
    }

    pub(crate) fn answer_never(&self) {
        self.answer(SILENCE.to_vec());
    }

    /// What `read` takes from each request to `path`.
    pub(crate) fn with_requests<T>(&self, path: &str, read: impl Fn(&Request) -> T) -> Vec<T> {
        self.requests
            .lock()
            .iter()
            .filter(|request| request.path == path)
            .map(read)
            .collect()
    }

    pub(crate) fn count(&self, path: &str) -> usize {
        self.with_requests(path, |_| ()).len()
    }

    /// The query of the last authorize address the browser opened.
    pub(crate) fn authorized(&self) -> HashMap<String, String> {
        self.issued.lock().authorize.clone()
    }

    /// The one refresh token OpenAI would still take.
    pub(crate) fn current_refresh(&self) -> String {
        self.issued.lock().refresh.clone()
    }

    /// The answer the browser was left with at the end of the last sign-in.
    pub(crate) fn shown(&self) -> String {
        for _ in 0..500 {
            if let Some(page) = self.shown.lock().take() {
                return page;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the browser was shown nothing");
    }

    /// The person's browser: reads the authorize address, then returns to
    /// GlassWork's loopback address with `reply`.
    pub(crate) fn browser(
        self: &Arc<Self>,
        reply: Reply,
    ) -> impl FnOnce(&str) -> Result<(), SignInError> + Send {
        let fake = Arc::clone(self);
        move |address: &str| {
            let address = url::Url::parse(address).unwrap();
            assert_eq!(address.path(), "/api/accounts/authorize");
            let query: HashMap<String, String> = address.query_pairs().into_owned().collect();
            let redirect = query["redirect_uri"].clone();
            let mut back = url::Url::parse(&redirect).unwrap();
            {
                let mut pairs = back.query_pairs_mut();
                pairs.append_pair("state", reply.state.unwrap_or(&query["state"]));
                match reply.error {
                    Some(error) => pairs.append_pair("error", error),
                    None => pairs.append_pair("code", &format!("{MARK}-code")),
                };
                let issued = fake.behavior.lock().client_id.clone();
                if let Some(client_id) = reply.client_id.unwrap_or(Some(issued.as_str())) {
                    pairs.append_pair("client_id", client_id);
                }
            }
            fake.issued.lock().authorize = query;
            let host = back.socket_addrs(|| None).unwrap()[0];
            let target = back[url::Position::BeforePath..].to_string();
            let shown = Arc::clone(&fake.shown);
            shown.lock().take();
            std::thread::spawn(move || {
                // A browser opens a spare connection, and asks for an icon.
                let _spare = TcpStream::connect(host).unwrap();
                get(host, "/favicon.ico");
                let page = get(host, &target);
                *shown.lock() = Some(page);
            });
            Ok(())
        }
    }

    fn serve(&self, mut socket: TcpStream) {
        let Some(request) = read_request(&mut socket) else {
            return;
        };
        self.journal
            .lock()
            .push(format!("{} {}", request.method, request.path));
        let redirect = self.behavior.lock().redirect.clone();
        let answer = match request.path.as_str() {
            path if redirect.is_some() => {
                let to = format!("{}{path}", redirect.unwrap_or_default());
                raw_answer(307, "text/plain", &[("Location", to.as_str())], "")
            }
            "/.well-known/openid-configuration" => json_answer(
                200,
                &json!({
                    "issuer": ISSUER,
                    "jwks_uri": format!("{}/keys", self.origin),
                    "revocation_endpoint": format!("{}/revoke", self.origin),
                }),
            ),
            "/keys" => json_answer(
                200,
                &json!({"keys": [
                    {"kty": "EC", "kid": "other"},
                    {"kty": "RSA", "kid": "own", "alg": "RS256", "use": "sig", "n": OWN_MODULUS, "e": "AQAB"},
                ]}),
            ),
            "/api/accounts/oauth/token" => self.token(&request.form()),
            "/revoke" => json_answer(self.behavior.lock().revoke_status, &json!({})),
            "/v1/models" | "/v1/responses" if !self.knows(request.bearer()) => {
                json_answer(401, &json!({"detail": "Unauthorized"}))
            }
            "/v1/models" => {
                let behavior = self.behavior.lock();
                json_answer(behavior.models.0, &behavior.models.1)
            }
            "/v1/responses" => self.answers.lock().pop_front().unwrap_or_else(|| {
                json_answer(500, &json!({"detail": "the test scripted no answer"}))
            }),
            _ => json_answer(404, &json!({"detail": "no such address"})),
        };
        self.requests.lock().push(request);
        if answer == SILENCE {
            std::thread::sleep(Duration::from_secs(60));
            return;
        }
        let _ = socket.write_all(&answer);
    }

    fn knows(&self, bearer: Option<&str>) -> bool {
        bearer.is_some_and(|token| self.issued.lock().access.iter().any(|known| known == token))
    }

    /// Forget every access token, as a disconnect in ChatGPT's settings does.
    pub(crate) fn disconnect(&self) {
        self.issued.lock().access.clear();
        self.behavior.lock().refresh_error = Some((400, "refresh_token_invalidated"));
    }

    fn token(&self, form: &HashMap<String, String>) -> Vec<u8> {
        let behavior = self.behavior.lock();
        let mut issued = self.issued.lock();
        let field = |name: &str| form.get(name).map(String::as_str).unwrap_or_default();
        let refused = |code: &str| json_answer(400, &json!({"error": {"code": code}}));
        if field("resource") != "https://api.openai.com/v1"
            || field("client_id") != behavior.client_id
        {
            return refused("invalid_client");
        }
        let id_token = match field("grant_type") {
            "authorization_code" => {
                let challenge =
                    URL_SAFE_NO_PAD.encode(Sha256::digest(field("code_verifier").as_bytes()));
                if field("code") != format!("{MARK}-code")
                    || challenge != issued.authorize["code_challenge"]
                    || field("redirect_uri") != issued.authorize["redirect_uri"]
                {
                    return refused("invalid_grant");
                }
                Some(behavior.id_token(&issued.authorize["nonce"]))
            }
            "refresh_token" => {
                if let Some((status, code)) = behavior.refresh_error {
                    return json_answer(status, &json!({"error": code}));
                }
                if form.contains_key("scope") {
                    return refused("invalid_scope");
                }
                if field("refresh_token") != issued.refresh {
                    return refused("refresh_token_reused");
                }
                None
            }
            _ => return refused("unsupported_grant_type"),
        };
        issued.serial += 1;
        let access = format!("{MARK}-access-{}", issued.serial);
        issued.refresh = format!("{MARK}-refresh-{}", issued.serial);
        issued.access.push(access.clone());
        json_answer(
            200,
            &json!({
                "access_token": access,
                "refresh_token": issued.refresh,
                "id_token": id_token,
                "token_type": "Bearer",
                "expires_in": behavior.expires_in,
                "scope": behavior.scopes,
                "earliest_refresh_at": NOW,
            }),
        )
    }
}

impl Behavior {
    fn id_token(&self, nonce: &str) -> String {
        let mut claims = json!({
            "iss": ISSUER,
            "aud": [self.client_id],
            "sub": "user-1",
            "email": "person@example.test",
            "exp": NOW + 3_600,
            "nonce": nonce,
        });
        for (name, value) in self.claims.as_object().unwrap() {
            claims[name] = value.clone();
        }
        signed(&claims, self.signed_by_stranger)
    }
}

fn signed(claims: &Value, by_stranger: bool) -> String {
    let part = |value: &Value| URL_SAFE_NO_PAD.encode(value.to_string());
    let content = format!(
        "{}.{}",
        part(&json!({"alg": "RS256", "kid": "own", "typ": "JWT"})),
        part(claims)
    );
    let key = if by_stranger { STRANGER_KEY } else { OWN_KEY };
    let key = ring::signature::RsaKeyPair::from_pkcs8(key).expect("the fixture key is readable");
    let mut signature = vec![0; 256]; // a 2048-bit key
    key.sign(
        &ring::signature::RSA_PKCS1_SHA256,
        &ring::rand::SystemRandom::new(),
        content.as_bytes(),
        &mut signature,
    )
    .unwrap();
    format!("{content}.{}", URL_SAFE_NO_PAD.encode(signature))
}

/// A device store in memory that writes its saves to the shared journal.
#[derive(Default)]
pub(crate) struct MemoryStore {
    pub(crate) account: Mutex<Account>,
    pub(crate) refresh: Mutex<Option<String>>,
    pub(crate) refuses_saves: Mutex<bool>,
    journal: Arc<Mutex<Vec<String>>>,
}

impl MemoryStore {
    pub(crate) fn beside(fake: &FakeOpenAi) -> Arc<Self> {
        Arc::new(Self {
            journal: fake.journal.clone(),
            ..Self::default()
        })
    }

    fn saves(&self) -> Result<(), String> {
        if *self.refuses_saves.lock() {
            return Err("the disk is full".into());
        }
        Ok(())
    }
}

impl Store for MemoryStore {
    fn account(&self) -> Result<Account, String> {
        Ok(self.account.lock().clone())
    }

    fn save_account(&self, account: &Account) -> Result<(), String> {
        self.saves()?;
        *self.account.lock() = account.clone();
        Ok(())
    }

    fn refresh_token(&self) -> Result<Option<String>, String> {
        Ok(self.refresh.lock().clone())
    }

    fn save_refresh_token(&self, token: &str) -> Result<(), String> {
        self.saves()?;
        self.journal.lock().push(format!("saved {token}"));
        *self.refresh.lock() = Some(token.into());
        Ok(())
    }

    fn delete_refresh_token(&self) -> Result<(), String> {
        *self.refresh.lock() = None;
        Ok(())
    }
}

/// A clock a test moves.
#[derive(Clone)]
pub(crate) struct TestClock(Arc<AtomicI64>);

impl TestClock {
    pub(crate) fn advance(&self, seconds: i64) {
        self.0.fetch_add(seconds, Ordering::SeqCst);
    }
}

/// A session on `fake` over `store`, as a launch of the app opens it.
pub(crate) fn session(fake: &FakeOpenAi, store: &Arc<MemoryStore>) -> (Arc<Session>, TestClock) {
    let clock = TestClock(Arc::new(AtomicI64::new(NOW)));
    let reads = clock.clone();
    let session = Session::new(
        fake.endpoints(),
        store.clone(),
        Box::new(move || reads.0.load(Ordering::SeqCst)),
    );
    (session, clock)
}

/// A fake OpenAI and a session signed in to it.
pub(crate) async fn signed_in() -> (Arc<FakeOpenAi>, Arc<MemoryStore>, Arc<Session>, TestClock) {
    let fake = FakeOpenAi::start();
    let store = MemoryStore::beside(&fake);
    let (session, clock) = session(&fake, &store);
    session
        .sign_in(fake.browser(Reply::default()))
        .await
        .expect("the fake sign-in works");
    (fake, store, session, clock)
}

pub(crate) fn json_answer(status: u16, body: &Value) -> Vec<u8> {
    raw_answer(status, "application/json", &[], &body.to_string())
}

/// An answer that streams `events`, as `/v1/responses` does.
pub(crate) fn stream_answer(events: &[Value]) -> Vec<u8> {
    let body: String = events
        .iter()
        .map(|event| format!("data: {event}\n\n"))
        .collect();
    raw_answer(200, "text/event-stream", &[], &body)
}

pub(crate) fn raw_answer(
    status: u16,
    content_type: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Vec<u8> {
    let mut answer = format!(
        "HTTP/1.1 {status} Fake\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nx-request-id: req_fake\r\nConnection: close\r\n",
        body.len()
    );
    for (name, value) in headers {
        answer.push_str(&format!("{name}: {value}\r\n"));
    }
    answer.push_str("\r\n");
    answer.push_str(body);
    answer.into_bytes()
}

/// A finished text answer.
pub(crate) fn text_answer(text: &str) -> Vec<u8> {
    stream_answer(&[
        json!({"type": "response.output_text.delta", "item_id": "m", "delta": text}),
        json!({"type": "response.completed", "response": {
            "id": "resp", "model": "gpt-6-sol", "status": "completed",
            "output": [{"type": "message", "id": "m", "role": "assistant",
                "content": [{"type": "output_text", "text": text}]}],
            "usage": {"input_tokens": 20, "output_tokens": 5, "total_tokens": 25},
        }}),
    ])
}

fn get(host: std::net::SocketAddr, target: &str) -> String {
    let mut socket = TcpStream::connect(host).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let _ = write!(socket, "GET {target} HTTP/1.1\r\nHost: {host}\r\n\r\n");
    let mut answer = Vec::new();
    let _ = socket.read_to_end(&mut answer);
    String::from_utf8_lossy(&answer).into_owned()
}

fn read_request(socket: &mut TcpStream) -> Option<Request> {
    socket.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let mut bytes = Vec::new();
    let mut chunk = [0; 8192];
    let (head, start, length) = loop {
        let read = socket.read(&mut chunk).ok().filter(|read| *read > 0)?;
        bytes.extend_from_slice(&chunk[..read]);
        if let Some(end) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&bytes[..end]).into_owned();
            let length = head
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())?
                })
                .unwrap_or(0);
            break (head, end + 4, length);
        }
    };
    while bytes.len() < start + length {
        let read = socket.read(&mut chunk).ok().filter(|read| *read > 0)?;
        bytes.extend_from_slice(&chunk[..read]);
    }
    let mut line = head.lines().next()?.split_whitespace();
    Some(Request {
        method: line.next()?.to_string(),
        path: line.next()?.to_string(),
        body: String::from_utf8_lossy(&bytes[start..start + length]).into_owned(),
        head,
    })
}
