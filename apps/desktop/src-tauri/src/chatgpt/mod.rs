//! "Sign in with ChatGPT": the person's own ChatGPT plan answers GlassWork's
//! requests, with no API key.
//!
//! - `wire`: every value and shape OpenAI's preview dictates, in one place.
//! - `callback`: the loopback address the browser returns to.
//! - `id_token`: proves who signed in.
//! - `store`: what stays on this device.
//! - `session`: tokens, refresh, sign-out and the model list.
//! - `error`: what the person reads when OpenAI refuses.
//!
//! The requests themselves are in `llm::openai_responses::chatgpt_plan`,
//! beside the OpenAI key route whose stream reader they share. This plan
//! serves the person inside GlassWork: OpenAI's terms let no other program
//! use it, so nothing that serves outside agents may reach this module.

mod callback;
mod error;
mod id_token;
mod session;
mod store;
pub(crate) mod wire;

#[cfg(test)]
pub(crate) mod fake_openai;
#[cfg(test)]
mod proof;
#[cfg(test)]
mod tests;

pub(crate) use error::{plain_word, scrubbed, LimitReached, Refusal, SessionError};
pub(crate) use session::{Bearer, ModelList, Session, SignInError, SignedOut, Status};
#[cfg(test)]
pub(crate) use store::REFRESH_TOKEN_SLOT;

use std::sync::{Arc, OnceLock};

/// The provider id. `openai` stays the API key route: neither ever stands in
/// for the other.
pub(crate) const PROVIDER_ID: &str = "chatgpt";
pub(crate) const PROVIDER_NAME: &str = "ChatGPT plan";

/// Credential-store slots only this module may write.
const SLOT_PREFIX: &str = "chatgpt";

/// The app's one sign-in. Building it reads nothing from this device.
pub(crate) fn shared() -> Arc<Session> {
    static SHARED: OnceLock<Arc<Session>> = OnceLock::new();
    SHARED
        .get_or_init(|| {
            Session::new(
                wire::Endpoints::default(),
                Arc::new(store::DeviceStore),
                Box::new(|| chrono::Utc::now().timestamp()),
            )
        })
        .clone()
}

/// Whether a provider name from the window names this module's credentials.
/// The API key commands refuse it: the window neither reads nor plants a
/// ChatGPT token.
pub(crate) fn owns_credential(provider: &str) -> bool {
    provider
        .trim()
        .to_ascii_lowercase()
        .starts_with(SLOT_PREFIX)
}

/// The provider whose catalog entry describes a model: the plan serves
/// OpenAI's own models. For context size and image support only, never for a
/// price, because the plan has none.
pub(crate) fn catalog_provider(provider: &str) -> &str {
    if provider == PROVIDER_ID {
        "openai"
    } else {
        provider
    }
}
