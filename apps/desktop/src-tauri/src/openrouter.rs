//! "Connect OpenRouter": the person approves GlassWork on OpenRouter's page,
//! and OpenRouter answers with an API key. It goes where a pasted key goes,
//! and from there on nothing tells the two apart.
//!
//! The steps are those of OpenRouter's guide, read on January 2, 2027:
//! <https://openrouter.ai/docs/guides/overview/auth/oauth>. OpenRouter keeps
//! no list of apps, so GlassWork has no registration or secret there.

#[cfg(test)]
mod tests;

use crate::llm::redact::remember_stored_secret;
use crate::loopback::{Badge, Loopback, Page, Query, ReturnTab};
use crate::mcp::oauth;
use std::sync::{Arc, OnceLock};
use tokio::sync::Notify;
use tokio::time::{timeout, Duration};
use zeroize::Zeroizing;

/// The provider whose key this saves.
const PROVIDER_ID: &str = "openrouter";

/// OpenRouter's page shows an app on this computer as its address, not by a
/// name, and asks the person to check it. So the address says GlassWork.
const CALLBACK_PATH: &str = "/glasswork";

const APPROVAL_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

const CONNECTED: Page = Page {
    heading: "OpenRouter is connected",
    detail: "GlassWork can now run models with your OpenRouter credits. You can close this tab and return to GlassWork.",
    badge: Badge::Check,
    failed: false,
};
const NOT_CONNECTED: Page = Page {
    heading: "OpenRouter isn’t connected",
    detail: "GlassWork saved nothing. Return to the app to see why and try again.",
    badge: Badge::Exclamation,
    failed: true,
};

/// Why OpenRouter was not connected. No key was saved, and one saved earlier
/// is as it was.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum ConnectError {
    #[error("Connecting OpenRouter was cancelled.")]
    Cancelled,
    #[error("GlassWork stopped waiting for OpenRouter after five minutes. Start again when you are ready.")]
    TimedOut,
    #[error("GlassWork could not open your browser to connect OpenRouter.")]
    NoBrowser,
    #[error("GlassWork could not listen for OpenRouter's answer on this computer. Try again.")]
    NoLoopback,
    /// OpenRouter leaves `state` out when the person presses Deny. Its guide
    /// names no other reason.
    #[error("OpenRouter did not approve GlassWork, so nothing was saved. If you didn't press Deny, try again.")]
    NotApproved,
    #[error("GlassWork refused an answer it did not ask for, and saved nothing. Try again.")]
    StateMismatch,
    #[error("OpenRouter's answer was incomplete ({0}), so nothing was saved. Try again.")]
    Incomplete(&'static str),
    #[error("OpenRouter says this approval has expired or was already used, so nothing was saved. Try again.")]
    Expired,
    #[error(
        "OpenRouter refused to finish connecting (HTTP {0}), so nothing was saved. Try again."
    )]
    Refused(u16),
    #[error("GlassWork could not reach OpenRouter to finish connecting, so nothing was saved. Check your internet connection, then try again.")]
    Unreachable,
    #[error("OpenRouter made a key, but GlassWork could not save it on this computer. You can delete that key on OpenRouter's keys page. {0}")]
    Storage(String),
}

/// OpenRouter's two addresses. A test points them at this machine.
struct Endpoints {
    approve: String,
    exchange: String,
}

/// No `Debug`: the key spends the person's credits.
#[derive(serde::Deserialize)]
struct Issued {
    key: String,
}

type SaveKey = Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

pub(crate) struct OpenRouter {
    endpoints: Endpoints,
    http: reqwest::Client,
    save: SaveKey,
    waiting: parking_lot::Mutex<Option<Arc<Notify>>>,
}

pub(crate) fn shared() -> &'static OpenRouter {
    static SHARED: OnceLock<OpenRouter> = OnceLock::new();
    SHARED.get_or_init(|| {
        OpenRouter::new(
            Endpoints {
                approve: "https://openrouter.ai/auth".into(),
                exchange: "https://openrouter.ai/api/v1/auth/keys".into(),
            },
            Arc::new(|key| {
                crate::storage::keychain::set_api_key(PROVIDER_ID, key)
                    .map_err(|error| error.to_string())
            }),
        )
    })
}

impl OpenRouter {
    fn new(endpoints: Endpoints, save: SaveKey) -> Self {
        // The code and the verifier go to OpenRouter alone: no redirect is
        // followed, and outside tests no plain-HTTP address is contacted.
        let http = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .https_only(!cfg!(test))
            .build()
            .expect("the HTTP client's TLS backend must initialise");
        Self {
            endpoints,
            http,
            save,
            waiting: parking_lot::Mutex::new(None),
        }
    }

    /// Get a key through the browser and save it. A new attempt ends one
    /// that still waits: a window that reloaded no longer knows of it.
    pub(crate) async fn connect(
        &self,
        open_browser: impl FnOnce(&str) -> Result<(), ConnectError> + Send,
    ) -> Result<(), ConnectError> {
        let cancelled = Arc::new(Notify::new());
        let earlier = self.waiting.lock().replace(cancelled.clone());
        if let Some(earlier) = earlier {
            earlier.notify_one();
        }
        let approved = tokio::select! {
            biased;
            () = cancelled.notified() => Err(ConnectError::Cancelled),
            approved = self.approve(open_browser) => approved,
        };
        self.waiting
            .lock()
            .take_if(|waiting| Arc::ptr_eq(waiting, &cancelled));
        let (key, tab) = approved?;

        // Too late to cancel: the person approved, so the key is saved whole.
        let save = self.save.clone();
        let saved = tokio::task::spawn_blocking(move || save(&key))
            .await
            .unwrap_or_else(|_| Err("The credential vault stopped answering.".into()))
            .map_err(ConnectError::Storage);
        tab.show(if saved.is_ok() {
            CONNECTED
        } else {
            NOT_CONNECTED
        })
        .await;
        saved
    }

    pub(crate) fn cancel(&self) {
        if let Some(waiting) = self.waiting.lock().as_ref() {
            waiting.notify_one();
        }
    }

    async fn approve(
        &self,
        open_browser: impl FnOnce(&str) -> Result<(), ConnectError> + Send,
    ) -> Result<(Zeroizing<String>, ReturnTab), ConnectError> {
        let loopback = Loopback::bind()
            .await
            .map_err(|_| ConnectError::NoLoopback)?;
        let (verifier, challenge) = oauth::pkce();
        let state = uuid::Uuid::new_v4().to_string();
        let mut address =
            url::Url::parse(&self.endpoints.approve).expect("OpenRouter's address is a URL");
        address.query_pairs_mut().extend_pairs([
            ("callback_url", loopback.address(CALLBACK_PATH).as_str()),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
            ("state", state.as_str()),
            ("key_label", "GlassWork"),
        ]);
        open_browser(address.as_str())?;
        let (code, tab) = timeout(
            APPROVAL_TIMEOUT,
            loopback.wait(NOT_CONNECTED, |target| judge(target, &state)),
        )
        .await
        .map_err(|_| ConnectError::TimedOut)??;
        match self.exchange(&code, &verifier).await {
            Ok(key) => Ok((key, tab)),
            Err(error) => {
                tab.show(NOT_CONNECTED).await;
                Err(error)
            }
        }
    }

    /// Trade the code for the key, which is wiped from memory once saved.
    async fn exchange(
        &self,
        code: &str,
        verifier: &str,
    ) -> Result<Zeroizing<String>, ConnectError> {
        let response = self
            .http
            .post(&self.endpoints.exchange)
            .json(&serde_json::json!({
                "code": code,
                "code_verifier": verifier,
                "code_challenge_method": "S256",
            }))
            .send()
            .await
            .map_err(|_| ConnectError::Unreachable)?;
        match response.status() {
            status if status.is_success() => {}
            reqwest::StatusCode::FORBIDDEN => return Err(ConnectError::Expired),
            status => return Err(ConnectError::Refused(status.as_u16())),
        }
        let body = response
            .bytes()
            .await
            .map_err(|_| ConnectError::Unreachable)?;
        let key = serde_json::from_slice::<Issued>(&body)
            .map(|issued| Zeroizing::new(issued.key))
            .ok()
            .filter(|key| !key.trim().is_empty())
            .ok_or(ConnectError::Incomplete("no key"))?;
        // Before it is saved, so that no log or report can carry it even if
        // saving fails.
        remember_stored_secret(&key);
        Ok(key)
    }
}

/// The code in a return to [`CALLBACK_PATH`], or `None` for another request.
/// `state` is compared before anything else in it is read.
fn judge(target: &str, expected_state: &str) -> Option<Result<String, ConnectError>> {
    let query = Query::of(target, CALLBACK_PATH)?;
    Some(if !query.has("state") {
        Err(ConnectError::NotApproved)
    } else if query.only("state") != Some(expected_state) {
        Err(ConnectError::StateMismatch)
    } else {
        query
            .only("code")
            .map(str::to_string)
            .ok_or(ConnectError::Incomplete("no code"))
    })
}
