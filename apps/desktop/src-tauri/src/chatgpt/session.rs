//! The one ChatGPT sign-in of this device: who is signed in, the tokens, and
//! the plan's model list.
//!
//! The rules this file keeps:
//! - One lock covers every change to the tokens, so there is one refresh at a
//!   time and everyone else waits for its result.
//! - A refresh runs on its own task. Stop drops the request that asked for
//!   it, and OpenAI has already replaced the old refresh token by then: an
//!   answer nobody saved would end the sign-in.
//! - A new refresh token is saved before the access token that came with it
//!   is handed out. If it can't be saved, no request goes out.
//! - Each sign-in has a number (`generation`). A run keeps the number it
//!   started with, so a sign-out ends it and it never moves to another
//!   sign-in.

use super::callback::{Callback, Loopback, ReturnPage, ReturnTab};
use super::error::{Refusal, SessionError};
use super::id_token::{self, Expected, Keys};
use super::store::{Account, Store};
use super::wire::{self, Authorization, Endpoints, PlanModel, TokenAnswer};
use crate::llm::redact::remember_stored_secret;
use crate::mcp::oauth;
use std::sync::Arc;
use tokio::sync::{watch, Mutex, MutexGuard, Notify};
use tokio::time::{sleep, timeout, Duration};

/// Long enough to create an account or pass a second check on the way.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Everything a sign-out may spend asking OpenAI to revoke the token.
const REVOKE_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_ANSWER_BYTES: usize = 2 * 1024 * 1024;
/// Waits before a token request is sent again after a connection that never
/// opened. OpenAI saw nothing, so the refresh token is unspent.
const RESEND_WAITS: [Duration; 2] = if cfg!(test) {
    [Duration::from_millis(1); 2]
} else {
    [Duration::from_secs(1), Duration::from_secs(3)]
};

/// Why a sign-in did not finish. Nothing on this device changed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum SignInError {
    #[error("The ChatGPT sign-in was cancelled.")]
    Cancelled,
    #[error("GlassWork is already waiting for a ChatGPT sign-in in your browser. Finish it there, or press Cancel first.")]
    AlreadyWaiting,
    #[error("GlassWork stopped waiting for the ChatGPT sign-in. Start again when you are ready.")]
    TimedOut,
    #[error("GlassWork could not open your browser to sign in.")]
    NoBrowser,
    #[error("GlassWork could not listen for the sign-in on this computer. Try again.")]
    NoLoopback,
    #[error("GlassWork refused a sign-in answer it did not ask for, and signed in to nothing. Start again from Settings > Models.")]
    StateMismatch,
    #[error("ChatGPT sign-in was declined.")]
    Declined,
    #[error("OpenAI refused the ChatGPT sign-in ({0}). Try again.")]
    Refused(&'static str),
    #[error(
        "OpenAI's sign-in answer was incomplete ({0}), so GlassWork did not sign in. Try again."
    )]
    Incomplete(&'static str),
    #[error("OpenAI answered for a different GlassWork registration, so GlassWork refused it and changed nothing.")]
    OtherClient,
    #[error("That is a different ChatGPT account from the one GlassWork is registered with on this device, so GlassWork refused it and changed nothing.")]
    OtherAccount,
    #[error("GlassWork could not verify the ChatGPT sign-in: {0}. Nothing changed. Try again.")]
    Unverified(&'static str),
    #[error("GlassWork could not reach OpenAI to finish the ChatGPT sign-in. Check your internet connection, then try again.")]
    Unreachable,
    #[error("GlassWork could not save the ChatGPT sign-in on this device: {0}")]
    Storage(String),
}

/// What the window may know. It carries no token.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Status {
    pub(crate) state: SignInState,
    pub(crate) email: Option<String>,
    pub(crate) plan_enabled: bool,
    /// Signed out because OpenAI ended the last sign-in.
    pub(crate) ended: bool,
    /// Still signed in, but OpenAI took back the plan use it had allowed.
    /// With plan use off and this false, the person never allowed it.
    pub(crate) plan_stopped: bool,
    /// The last good model list, so a launch names the chosen model without
    /// asking OpenAI.
    pub(crate) models: Vec<PlanModel>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SignInState {
    SignedOut,
    SigningIn,
    SignedIn,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SignedOut {
    /// Whether OpenAI confirmed that the sign-in is revoked there.
    pub(crate) confirmed: bool,
}

/// The plan's models: the last good list, and why it could not be renewed.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ModelList {
    pub(crate) models: Vec<PlanModel>,
    pub(crate) error: Option<String>,
}

/// The access token for one request.
pub(crate) struct Bearer {
    pub(crate) token: String,
    pub(crate) generation: u64,
}

impl std::fmt::Debug for Bearer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "Bearer(sign-in {})", self.generation)
    }
}

struct Access {
    token: String,
    expires_at: i64,
}

#[derive(Default)]
struct State {
    loaded: bool,
    account: Account,
    refresh: Option<String>,
    /// `refresh` is newer than the saved one.
    unsaved: bool,
    access: Option<Access>,
}

impl State {
    /// Why there is no sign-in to use.
    fn over(&self) -> SessionError {
        if self.refresh.is_none() && self.account.stopped_by_openai {
            SessionError::Ended
        } else {
            SessionError::SignedOut
        }
    }

    fn plan_allowed(&self) -> Result<(), SessionError> {
        match (self.account.plan_enabled, self.account.stopped_by_openai) {
            (true, _) => Ok(()),
            (false, true) => Err(SessionError::PlanStopped),
            (false, false) => Err(SessionError::PlanOff),
        }
    }
}

pub(crate) struct Session {
    endpoints: Endpoints,
    http: reqwest::Client,
    store: Arc<dyn Store>,
    state: Mutex<State>,
    generation: watch::Sender<u64>,
    /// The latest status, so the window never waits behind a refresh.
    published: parking_lot::Mutex<Option<Status>>,
    waiting: parking_lot::Mutex<Option<Arc<Notify>>>,
    /// Epoch seconds. A test moves it.
    now: Clock,
}

pub(super) type Clock = Box<dyn Fn() -> i64 + Send + Sync>;

impl Session {
    pub(super) fn new(endpoints: Endpoints, store: Arc<dyn Store>, now: Clock) -> Arc<Self> {
        // Tokens go to OpenAI's own servers alone: no redirect is followed,
        // and outside tests no plain-HTTP address is contacted.
        let http = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .https_only(!cfg!(test))
            .build()
            .expect("the HTTP client's TLS backend must initialise");
        Arc::new(Self {
            endpoints,
            http,
            store,
            state: Mutex::default(),
            generation: watch::Sender::new(0),
            published: parking_lot::Mutex::new(None),
            waiting: parking_lot::Mutex::new(None),
            now,
        })
    }

    pub(crate) fn api_base(&self) -> &str {
        &self.endpoints.api
    }

    /// Resolves when the sign-in numbered `generation` is over, with why. It
    /// never waits for the lock: a sign-out holds that while OpenAI answers.
    pub(crate) async fn ended(&self, generation: u64) -> SessionError {
        let mut current = self.generation.subscribe();
        // The sender lives as long as the session, so this never errors.
        let _ = current.wait_for(|number| *number != generation).await;
        let by_openai = self
            .published
            .lock()
            .as_ref()
            .is_some_and(|status| status.ended);
        if by_openai {
            SessionError::Ended
        } else {
            SessionError::SignedOut
        }
    }

    // --- status ----------------------------------------------------------

    pub(crate) async fn status(&self) -> Result<Status, SessionError> {
        let published = self.published.lock().clone();
        let mut status = match published {
            Some(status) => status,
            None => {
                let state = self.loaded_state().await?;
                status_of(&state)
            }
        };
        if self.waiting.lock().is_some() {
            status.state = SignInState::SigningIn;
        }
        Ok(status)
    }

    fn publish(&self, state: &State) {
        // Only a settled answer is kept: see `loaded_state`.
        *self.published.lock() = state.loaded.then(|| status_of(state));
    }

    /// The state, read from this device on first use.
    async fn loaded_state(&self) -> Result<MutexGuard<'_, State>, SessionError> {
        let mut state = self.state.lock().await;
        if !state.loaded {
            let (account, refresh) = self
                .stored(|store| {
                    let account = store.account()?;
                    // Someone who never signed in costs no credential read.
                    let refresh = if account.signed_in {
                        store.refresh_token()?
                    } else {
                        None
                    };
                    Ok((account, refresh))
                })
                .await
                .map_err(SessionError::Storage)?;
            if let Some(token) = refresh.as_deref() {
                remember_stored_secret(token);
            }
            // The credential store answers "nothing" for a vault it could not
            // read, too. Ask again next time rather than forget the sign-in.
            state.loaded = refresh.is_some() || !account.signed_in;
            state.account = account;
            state.refresh = refresh;
            self.publish(&state);
        }
        Ok(state)
    }

    /// Run one blocking store call off the async threads.
    async fn stored<T: Send + 'static>(
        &self,
        call: impl FnOnce(&dyn Store) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || call(store.as_ref()))
            .await
            .unwrap_or_else(|_| Err("the credential store stopped answering".to_string()))
    }

    // --- tokens ----------------------------------------------------------

    /// A token that is good for at least another minute. `run` is the
    /// sign-in the caller's run started on, if it has one.
    pub(crate) async fn token(self: &Arc<Self>, run: Option<u64>) -> Result<Bearer, SessionError> {
        let session = Arc::clone(self);
        tokio::spawn(async move { session.token_now(run).await })
            .await
            .unwrap_or(Err(SessionError::Unreachable))
    }

    async fn token_now(&self, run: Option<u64>) -> Result<Bearer, SessionError> {
        let mut state = self.loaded_state().await?;
        let generation = *self.generation.borrow();
        if run.is_some_and(|started| started != generation) || state.refresh.is_none() {
            return Err(state.over());
        }
        state.plan_allowed()?;
        self.save_rotated(&mut state).await?;
        let now = (self.now)();
        if state
            .access
            .as_ref()
            .is_none_or(|access| oauth::is_expired(Some(access.expires_at), now))
        {
            self.refresh(&mut state).await?;
        }
        state.plan_allowed()?;
        let access = state.access.as_ref().ok_or(SessionError::Unreachable)?;
        Ok(Bearer {
            token: access.token.clone(),
            generation,
        })
    }

    /// OpenAI did not take `token`. Ask for a new one: a refusal of that is
    /// what confirms that the sign-in is over. `Ok` means it still stands.
    pub(crate) async fn check_refused(
        self: &Arc<Self>,
        bearer: &Bearer,
    ) -> Result<(), SessionError> {
        {
            let mut state = self.state.lock().await;
            if state
                .access
                .as_ref()
                .is_some_and(|access| access.token == bearer.token)
            {
                state.access = None;
            }
        }
        self.token(Some(bearer.generation)).await.map(|_| ())
    }

    /// Trade the refresh token for a new pair. The caller holds the lock.
    async fn refresh(&self, state: &mut State) -> Result<(), SessionError> {
        let (Some(client_id), Some(refresh)) =
            (state.account.client_id.clone(), state.refresh.clone())
        else {
            return Err(SessionError::SignedOut);
        };
        state.access = None;
        let (status, body) = self
            .post_form(
                &self.endpoints.token(),
                &wire::refresh_form(&client_id, &refresh),
            )
            .await
            .ok_or(SessionError::Unreachable)?;
        if !status.is_success() {
            let code = wire::auth_error_code(&body);
            if wire::ends_the_sign_in(code) {
                self.end(state).await;
                return Err(SessionError::Ended);
            }
            return Err(SessionError::NotRenewed(code));
        }
        let answer =
            TokenAnswer::parse(&body).ok_or(SessionError::NotRenewed("unreadable answer"))?;
        remember_stored_secret(&answer.access_token);
        // An answer without one keeps the old token (RFC 6749, section 6).
        if let Some(rotated) = answer
            .refresh_token
            .as_deref()
            .filter(|token| !token.is_empty() && *token != refresh)
        {
            remember_stored_secret(rotated);
            state.refresh = Some(rotated.to_string());
            state.unsaved = true;
        }
        let granted = answer.plan_granted().unwrap_or(state.account.plan_enabled);
        if granted != state.account.plan_enabled {
            state.account.plan_enabled = granted;
            state.account.stopped_by_openai = !granted;
            let account = state.account.clone();
            // The next refresh says it again, so a failed save costs nothing.
            if let Err(error) = self.stored(move |store| store.save_account(&account)).await {
                tracing::warn!("Could not save the ChatGPT plan permission: {error}");
            }
        }
        state.access = Some(Access {
            expires_at: answer.expires_at((self.now)()),
            token: answer.access_token,
        });
        self.publish(state);
        self.save_rotated(state).await
    }

    /// Save a refresh token that is newer than the stored one. Every hand-out
    /// of an access token comes after this.
    async fn save_rotated(&self, state: &mut State) -> Result<(), SessionError> {
        if state.unsaved {
            let token = state.refresh.clone().unwrap_or_default();
            self.stored(move |store| store.save_refresh_token(&token))
                .await
                .map_err(SessionError::Storage)?;
            state.unsaved = false;
        }
        Ok(())
    }

    /// OpenAI ended the sign-in: forget the tokens and stop what runs on it.
    async fn end(&self, state: &mut State) {
        if let Err(error) = self.clear(state, true).await {
            tracing::warn!("Could not clear an ended ChatGPT sign-in from this device: {error}");
        }
        self.publish(state);
        // Last, so a run it stops finds the reason published.
        self.next_generation();
    }

    fn next_generation(&self) {
        self.generation.send_modify(|number| *number += 1);
    }

    /// Forget the tokens here first, so a device that can't delete them still
    /// never uses them again.
    async fn clear(&self, state: &mut State, by_openai: bool) -> Result<(), String> {
        state.access = None;
        state.refresh = None;
        state.unsaved = false;
        state.loaded = true;
        state.account.forget_sign_in();
        state.account.stopped_by_openai = by_openai;
        let account = state.account.clone();
        self.stored(move |store| {
            let marked = store.save_account(&account);
            store.delete_refresh_token().and(marked)
        })
        .await
    }

    /// POST a form, following no redirect. `None` when OpenAI could not be
    /// reached. Resent only when the connection never opened.
    async fn post_form(
        &self,
        address: &str,
        form: &[(&'static str, &str)],
    ) -> Option<(reqwest::StatusCode, Vec<u8>)> {
        let mut waits = RESEND_WAITS.iter();
        let response = loop {
            match self.http.post(address).form(form).send().await {
                Ok(response) => break response,
                Err(error) if error.is_connect() => sleep(*waits.next()?).await,
                Err(_) => return None,
            }
        };
        let status = response.status();
        Some((status, read_capped(response).await?))
    }

    async fn get_json<T: serde::de::DeserializeOwned>(&self, address: &str) -> Option<T> {
        let response = self.http.get(address).send().await.ok()?;
        if !response.status().is_success() {
            return None;
        }
        serde_json::from_slice(&read_capped(response).await?).ok()
    }

    /// An address OpenAI publishes for its sign-in server.
    async fn published_address(&self, name: &str) -> Option<String> {
        let document: serde_json::Value = self.get_json(&self.endpoints.discovery()).await?;
        self.endpoints.on_auth_server(document[name].as_str()?)
    }

    // --- signing in ------------------------------------------------------

    /// Sign in through the browser. Until the answer is proven genuine,
    /// nothing on this device changes, whatever goes wrong.
    pub(crate) async fn sign_in(
        self: &Arc<Self>,
        open_browser: impl FnOnce(&str) -> Result<(), SignInError> + Send,
    ) -> Result<Status, SignInError> {
        let waiting = Waiting::start(self)?;
        let (proven, tab) = tokio::select! {
            biased;
            () = waiting.cancelled() => return Err(SignInError::Cancelled),
            proven = self.prove(open_browser) => proven?,
        };
        let session = Arc::clone(self);
        // Its own task: a half-saved sign-in must not be left behind.
        let ended = tokio::spawn(async move { session.adopt(proven).await })
            .await
            .unwrap_or_else(|_| Err(SignInError::Storage("it stopped unexpectedly".into())));
        tab.show(match &ended {
            Ok(status) if status.plan_enabled => ReturnPage::SignedIn,
            Ok(_) => ReturnPage::PlanOff,
            Err(_) => ReturnPage::Failed,
        })
        .await;
        ended
    }

    pub(crate) fn cancel_sign_in(&self) {
        if let Some(waiting) = self.waiting.lock().as_ref() {
            waiting.notify_one();
        }
    }

    async fn prove(
        &self,
        open_browser: impl FnOnce(&str) -> Result<(), SignInError> + Send,
    ) -> Result<(Proven, ReturnTab), SignInError> {
        let (host_id, known, account_id, reconsent) = {
            let mut state = self.loaded_state().await.map_err(storage_error)?;
            let host_id = match state.account.host_id.clone() {
                Some(host_id) => host_id,
                None => {
                    let host_id = format!("urn:uuid:{}", uuid::Uuid::new_v4());
                    let mut account = state.account.clone();
                    account.host_id = Some(host_id.clone());
                    let saved = account.clone();
                    self.stored(move |store| store.save_account(&saved))
                        .await
                        .map_err(SignInError::Storage)?;
                    state.account = account;
                    host_id
                }
            };
            (
                host_id,
                state.account.client_id.clone(),
                state.account.account_id.clone(),
                state.account.signed_in && !state.account.plan_enabled,
            )
        };

        let loopback = Loopback::bind().await?;
        let redirect_uri = loopback.redirect_uri();
        let (verifier, challenge) = oauth::pkce();
        let (state, nonce) = (
            uuid::Uuid::new_v4().to_string(),
            uuid::Uuid::new_v4().to_string(),
        );
        open_browser(&wire::authorize_url(
            &self.endpoints,
            &Authorization {
                client_id: known.as_deref(),
                host_id: &host_id,
                redirect_uri: &redirect_uri,
                state: &state,
                nonce: &nonce,
                challenge: &challenge,
                reconsent,
            },
        ))?;
        let (callback, tab) = timeout(SIGN_IN_TIMEOUT, loopback.wait(&state))
            .await
            .map_err(|_| SignInError::TimedOut)??;
        let attempt = Attempt {
            known,
            account_id,
            verifier,
            redirect_uri,
            nonce,
        };
        match self.exchange(callback, attempt).await {
            Ok(proven) => Ok((proven, tab)),
            Err(error) => {
                tab.show(ReturnPage::Failed).await;
                Err(error)
            }
        }
    }

    /// Trade the code for tokens, and check who they belong to.
    async fn exchange(&self, callback: Callback, attempt: Attempt) -> Result<Proven, SignInError> {
        let Attempt {
            known,
            account_id,
            verifier,
            redirect_uri,
            nonce,
        } = attempt;
        let client_id = match (known, callback.client_id) {
            (Some(known), Some(returned)) if returned != known => {
                return Err(SignInError::OtherClient)
            }
            (Some(known), _) => known,
            (None, Some(issued)) if issued != wire::FIRST_CLIENT_ID => issued,
            (None, _) => return Err(SignInError::Incomplete("no client id")),
        };

        let (status, body) = self
            .post_form(
                &self.endpoints.token(),
                &wire::code_form(&client_id, &callback.code, &verifier, &redirect_uri),
            )
            .await
            .ok_or(SignInError::Unreachable)?;
        if !status.is_success() {
            return Err(SignInError::Refused(wire::auth_error_code(&body)));
        }
        let answer = TokenAnswer::parse(&body).ok_or(SignInError::Incomplete("no access token"))?;
        let refresh = answer
            .refresh_token
            .clone()
            .filter(|token| !token.is_empty())
            .ok_or(SignInError::Incomplete("no refresh token"))?;
        let id_token = answer
            .id_token
            .as_deref()
            .ok_or(SignInError::Incomplete("no ID token"))?;
        let address = self
            .published_address("jwks_uri")
            .await
            .ok_or(SignInError::Unreachable)?;
        let keys: Keys = self
            .get_json(&address)
            .await
            .ok_or(SignInError::Unreachable)?;
        let identity = id_token::verify(
            id_token,
            &keys,
            &Expected {
                client_id: &client_id,
                nonce: &nonce,
                now: (self.now)(),
            },
        )
        .map_err(SignInError::Unverified)?;
        // The issued client id belongs to one account and workspace.
        if account_id.is_some_and(|known| known != identity.account_id) {
            return Err(SignInError::OtherAccount);
        }
        Ok(Proven {
            client_id,
            identity,
            plan_enabled: answer.plan_granted().unwrap_or(false),
            refresh,
            access: Access {
                expires_at: answer.expires_at((self.now)()),
                token: answer.access_token,
            },
        })
    }

    /// Save a proven sign-in and make it the current one.
    async fn adopt(&self, proven: Proven) -> Result<Status, SignInError> {
        remember_stored_secret(&proven.refresh);
        remember_stored_secret(&proven.access.token);
        let mut state = self.loaded_state().await.map_err(storage_error)?;
        let account = Account {
            client_id: Some(proven.client_id),
            account_id: Some(proven.identity.account_id),
            email: proven.identity.email,
            signed_in: true,
            plan_enabled: proven.plan_enabled,
            stopped_by_openai: false,
            ..state.account.clone()
        };
        let (saved, refresh, earlier) = (
            account.clone(),
            proven.refresh.clone(),
            state.refresh.clone(),
        );
        self.stored(move |store| {
            store.save_refresh_token(&refresh)?;
            store.save_account(&saved).inspect_err(|_| {
                // Back to the sign-in that was here, or to none.
                let _ = match earlier {
                    Some(earlier) => store.save_refresh_token(&earlier),
                    None => store.delete_refresh_token(),
                };
            })
        })
        .await
        .map_err(SignInError::Storage)?;
        // Runs on an earlier sign-in end with it.
        self.next_generation();
        *state = State {
            loaded: true,
            account,
            refresh: Some(proven.refresh),
            unsaved: false,
            access: Some(proven.access),
        };
        self.publish(&state);
        Ok(status_of(&state))
    }

    // --- signing out -----------------------------------------------------

    /// Stop what runs on the plan, ask OpenAI to revoke the sign-in, then
    /// forget it here, whether or not OpenAI answered.
    pub(crate) async fn sign_out(self: &Arc<Self>) -> Result<SignedOut, String> {
        let session = Arc::clone(self);
        tokio::spawn(async move { session.sign_out_now().await })
            .await
            .unwrap_or_else(|_| {
                Err("The ChatGPT sign-out stopped unexpectedly. Try again.".to_string())
            })
    }

    async fn sign_out_now(&self) -> Result<SignedOut, String> {
        self.next_generation();
        let mut state = self
            .loaded_state()
            .await
            .map_err(|error| error.to_string())?;
        let confirmed = match (&state.account.client_id, &state.refresh) {
            (Some(client_id), Some(refresh)) => {
                timeout(REVOKE_TIMEOUT, self.revoke(client_id, refresh))
                    .await
                    .unwrap_or(false)
            }
            // A token this device could not read was not revoked either.
            _ => !state.account.signed_in,
        };
        let cleared = self.clear(&mut state, false).await;
        // Whatever took a token while OpenAI was being asked ends too.
        self.next_generation();
        self.publish(&state);
        cleared.map_err(|error| {
            format!("GlassWork stopped using your ChatGPT sign-in, but could not remove it from this device: {error}")
        })?;
        Ok(SignedOut { confirmed })
    }

    async fn revoke(&self, client_id: &str, refresh: &str) -> bool {
        let form = wire::revoke_form(client_id, refresh);
        let mut waits = RESEND_WAITS.iter();
        loop {
            let status = match self.published_address("revocation_endpoint").await {
                Some(address) => self
                    .post_form(&address, &form)
                    .await
                    .map(|(status, _)| status),
                None => None,
            };
            match status {
                Some(status) if status.is_success() => return true,
                Some(status) if !status.is_server_error() => return false,
                _ => {}
            }
            let Some(wait) = waits.next() else {
                return false;
            };
            sleep(*wait).await;
        }
    }

    // --- models ----------------------------------------------------------

    /// The plan's models from OpenAI, or the last good list and the reason.
    pub(crate) async fn models(self: &Arc<Self>) -> ModelList {
        let error = self.fetch_models().await.err();
        ModelList {
            models: self.state.lock().await.account.models.clone(),
            error,
        }
    }

    async fn fetch_models(self: &Arc<Self>) -> Result<(), String> {
        const NO_ANSWER: &str = "GlassWork could not reach OpenAI for your plan's models.";
        let bearer = self.token(None).await.map_err(|error| error.to_string())?;
        let response = self
            .http
            .get(format!("{}/models", self.endpoints.api))
            .bearer_auth(&bearer.token)
            .send()
            .await
            .map_err(|_| NO_ANSWER)?;
        let status = response.status();
        let request_id = wire::request_id(response.headers());
        let body = read_capped(response).await.ok_or(NO_ANSWER)?;
        if !status.is_success() {
            let refusal = Refusal::from_http(
                status.as_u16(),
                &String::from_utf8_lossy(&body),
                request_id.as_deref(),
                &bearer.token,
            );
            if matches!(refusal, Refusal::Unauthorized(_)) {
                self.check_refused(&bearer)
                    .await
                    .map_err(|error| error.to_string())?;
            }
            return Err(refusal.text());
        }
        let models = wire::listed_models(&body).ok_or("OpenAI's model list was unreadable.")?;
        let mut state = self.state.lock().await;
        // A sign-out since the request leaves its answer behind.
        if *self.generation.borrow() == bearer.generation && state.account.models != models {
            state.account.models = models;
            self.publish(&state);
            let account = state.account.clone();
            // The list is a convenience: a failed save costs only that.
            if let Err(error) = self.stored(move |store| store.save_account(&account)).await {
                tracing::warn!("Could not save the ChatGPT plan's model list: {error}");
            }
        }
        Ok(())
    }
}

/// What a sign-in's answer is checked against. No `Debug`: the verifier
/// proves that the code is ours.
struct Attempt {
    /// The client id and account an earlier sign-in here was issued.
    known: Option<String>,
    account_id: Option<String>,
    verifier: String,
    redirect_uri: String,
    nonce: String,
}

/// A sign-in whose every check passed, not yet saved.
struct Proven {
    client_id: String,
    identity: id_token::Identity,
    plan_enabled: bool,
    refresh: String,
    access: Access,
}

/// Holds the one place for a sign-in in progress, and gives it up on any end.
struct Waiting<'a> {
    session: &'a Session,
    cancel: Arc<Notify>,
}

impl<'a> Waiting<'a> {
    fn start(session: &'a Session) -> Result<Self, SignInError> {
        let mut waiting = session.waiting.lock();
        if waiting.is_some() {
            return Err(SignInError::AlreadyWaiting);
        }
        let cancel = Arc::new(Notify::new());
        *waiting = Some(cancel.clone());
        Ok(Self { session, cancel })
    }

    async fn cancelled(&self) {
        self.cancel.notified().await;
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        *self.session.waiting.lock() = None;
    }
}

fn status_of(state: &State) -> Status {
    let signed_in = state.refresh.is_some();
    Status {
        state: if signed_in {
            SignInState::SignedIn
        } else {
            SignInState::SignedOut
        },
        email: state.account.email.clone().filter(|_| signed_in),
        plan_enabled: signed_in && state.account.plan_enabled,
        ended: !signed_in && state.account.stopped_by_openai,
        plan_stopped: signed_in && !state.account.plan_enabled && state.account.stopped_by_openai,
        models: state.account.models.clone(),
    }
}

fn storage_error(error: SessionError) -> SignInError {
    SignInError::Storage(match error {
        SessionError::Storage(detail) => detail,
        other => other.to_string(),
    })
}

/// A body no larger than any of these answers needs, or `None`.
async fn read_capped(mut response: reqwest::Response) -> Option<Vec<u8>> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if body.len() + chunk.len() > MAX_ANSWER_BYTES {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    Some(body)
}
