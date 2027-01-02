//! The loopback address the browser returns to after a ChatGPT sign-in.
//!
//! One request ends the wait: the one for `/auth/callback`. Its `state` is
//! compared before anything else in it is believed, an error included, and a
//! wrong one always gets the same refusal. The browser then shows one of three
//! fixed pages ([`ReturnPage`]), never text from the address. The listener and
//! the page's frame are `crate::loopback`'s.

use super::session::SignInError;
use super::wire;
use crate::loopback::{self, Badge, Page, Query};

pub(super) use crate::loopback::ReturnTab;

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

impl From<ReturnPage> for Page {
    fn from(page: ReturnPage) -> Self {
        let (heading, detail, badge) = match page {
            ReturnPage::SignedIn => (
                "You’re signed in with ChatGPT",
                "GlassWork can now use your ChatGPT plan. You can close this tab and return to GlassWork.",
                Badge::Check,
            ),
            ReturnPage::PlanOff => (
                "ChatGPT connection succeeded",
                "Please turn on access inside the GlassWork app by going to Settings &gt; Models &gt; Turn on plan use.",
                Badge::Exclamation,
            ),
            ReturnPage::Failed => (
                "Sign-in didn’t finish",
                "Nothing changed in GlassWork. Return to the app to see why and try again.",
                Badge::Exclamation,
            ),
        };
        Self {
            heading,
            detail,
            badge,
            failed: page == ReturnPage::Failed,
        }
    }
}

pub(super) struct Loopback(loopback::Loopback);

impl Loopback {
    /// Open before the browser is, on a port the system picks.
    pub(super) async fn bind() -> Result<Self, SignInError> {
        loopback::Loopback::bind()
            .await
            .map(Self)
            .map_err(|_| SignInError::NoLoopback)
    }

    pub(super) fn redirect_uri(&self) -> String {
        self.0.address(wire::CALLBACK_PATH)
    }

    pub(super) async fn wait(self, state: &str) -> Result<(Callback, ReturnTab), SignInError> {
        self.0
            .wait(ReturnPage::Failed, |target| judge(target, state))
            .await
    }
}

/// `None` for a request that is not the callback (a favicon, say).
fn judge(target: &str, expected_state: &str) -> Option<Result<Callback, SignInError>> {
    let query = Query::of(target, wire::CALLBACK_PATH)?;
    Some(if query.only("state") != Some(expected_state) {
        Err(SignInError::StateMismatch)
    } else if query.has("error") {
        Err(match query.only("error") {
            Some("access_denied") => SignInError::Declined,
            code => SignInError::Refused(wire::known_auth_code(code.unwrap_or_default())),
        })
    } else if let Some(code) = query.only("code") {
        Ok(Callback {
            code: code.to_string(),
            client_id: query.only("client_id").map(str::to_string),
        })
    } else {
        Err(SignInError::Incomplete("no sign-in code"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loopback::script_of;
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    use sha2::{Digest, Sha256};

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
            let html = Page::from(page).html();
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
