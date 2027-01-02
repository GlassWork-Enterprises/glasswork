//! The sign-in, its tokens and its end, against a fake OpenAI.

use super::error::SessionError;
use super::fake_openai::{
    session, signed_in, FakeOpenAi, MemoryStore, Reply, MARK, NOW, PLAN_SCOPES,
};
use super::session::{SignInError, SignInState};
use super::store::{Account, Store};
use super::wire;
use serde_json::json;
use std::sync::Arc;

const TOKEN: &str = "/api/accounts/oauth/token";

/// The status and stored state after a sign-in that must change nothing.
async fn assert_signed_out(store: &MemoryStore, session: &super::Session) {
    let status = session.status().await.unwrap();
    assert_eq!(status.state, SignInState::SignedOut);
    assert_eq!(status.email, None);
    assert_eq!(*store.refresh.lock(), None);
    let account = store.account.lock().clone();
    assert_eq!(account.client_id, None);
    assert!(!account.signed_in);
}

#[tokio::test]
async fn a_first_sign_in_registers_this_device_and_keeps_only_what_it_needs() {
    let (fake, store, session, _) = signed_in().await;

    let query = fake.authorized();
    for (name, value) in [
        ("response_type", "code"),
        ("client_id", "dynamic_agent_client"),
        ("agent_name_hint", "GlassWork"),
        ("scope", PLAN_SCOPES),
        ("resource", "https://api.openai.com/v1"),
        ("code_challenge_method", "S256"),
    ] {
        assert_eq!(query[name], value, "{name}");
    }
    let redirect = &query["redirect_uri"];
    assert!(redirect.starts_with("http://127.0.0.1:"), "{redirect}");
    assert!(redirect.ends_with("/auth/callback"), "{redirect}");
    assert!(query["ext_agent_host_id"].starts_with("urn:uuid:"));
    assert!(!query.contains_key("prompt"));

    let status = session.status().await.unwrap();
    assert_eq!(status.state, SignInState::SignedIn);
    assert_eq!(status.email.as_deref(), Some("person@example.test"));
    assert!(status.plan_enabled);

    let account = store.account.lock().clone();
    assert_eq!(account.client_id.as_deref(), Some("app_issued"));
    assert_eq!(account.host_id.as_ref(), query.get("ext_agent_host_id"));
    assert_eq!(*store.refresh.lock(), Some(fake.current_refresh()));
    // The account record, and what the window is told, hold no token.
    let visible = format!(
        "{}{}",
        serde_json::to_string(&account).unwrap(),
        serde_json::to_string(&status).unwrap()
    );
    assert!(
        !visible.contains(MARK) && !visible.contains("eyJ"),
        "{visible}"
    );
}

#[tokio::test]
async fn a_later_sign_in_reuses_the_client_and_host_ids() {
    let (fake, store, session, _) = signed_in().await;
    let first = fake.authorized();
    session.sign_out().await.unwrap();

    // The callback may leave the client id out this time.
    let reply = Reply {
        client_id: Some(None),
        ..Reply::default()
    };
    session.sign_in(fake.browser(reply)).await.unwrap();

    let second = fake.authorized();
    assert_eq!(second["client_id"], "app_issued");
    assert_eq!(second["ext_agent_host_id"], first["ext_agent_host_id"]);
    assert!(!second.contains_key("agent_name_hint"));
    for fresh in ["state", "nonce", "code_challenge"] {
        assert_ne!(second[fresh], first[fresh], "{fresh}");
    }
    assert_eq!(
        store.account.lock().client_id.as_deref(),
        Some("app_issued")
    );
}

#[tokio::test]
async fn every_bad_answer_leaves_a_new_device_signed_out() {
    let replies = [
        (
            Reply {
                state: Some("wrong"),
                ..Reply::default()
            },
            SignInError::StateMismatch,
        ),
        (
            Reply {
                state: Some("wrong"),
                error: Some("access_denied"),
                ..Reply::default()
            },
            SignInError::StateMismatch,
        ),
        (
            Reply {
                error: Some("access_denied"),
                ..Reply::default()
            },
            SignInError::Declined,
        ),
        (
            Reply {
                error: Some("server_error"),
                ..Reply::default()
            },
            SignInError::Refused("server_error"),
        ),
        (
            Reply {
                client_id: Some(None),
                ..Reply::default()
            },
            SignInError::Incomplete("no client id"),
        ),
        (
            Reply {
                client_id: Some(Some("dynamic_agent_client")),
                ..Reply::default()
            },
            SignInError::Incomplete("no client id"),
        ),
    ];
    for (reply, expected) in replies {
        let fake = FakeOpenAi::start();
        let store = MemoryStore::beside(&fake);
        let (session, _) = session(&fake, &store);
        let error = session.sign_in(fake.browser(reply)).await.unwrap_err();
        assert_eq!(error, expected);
        // Refused before any code or token was exchanged.
        assert_eq!(fake.count(TOKEN), 0, "{error}");
        assert_signed_out(&store, &session).await;
    }
}

#[tokio::test]
async fn every_unproven_id_token_leaves_a_new_device_signed_out() {
    for (claims, stranger, reason) in [
        (json!({}), true, "its signature is not OpenAI's"),
        (
            json!({"nonce": "wrong"}),
            false,
            "it belongs to another sign-in",
        ),
        (
            json!({"aud": "app_other"}),
            false,
            "it was issued for another app",
        ),
        (
            json!({"aud": ["app_issued", "app_other"]}),
            false,
            "it was issued for another app",
        ),
        (
            json!({"aud": "dynamic_agent_client"}),
            false,
            "it was issued for another app",
        ),
        (
            json!({"iss": "https://auth.example.test"}),
            false,
            "another service issued it",
        ),
        (
            json!({"exp": NOW - 3_600}),
            false,
            "it has expired. Check that this computer's clock is right",
        ),
        (json!({"exp": null}), false, "it has no expiry"),
        (json!({"sub": ""}), false, "it names no account"),
    ] {
        let fake = FakeOpenAi::start();
        {
            let mut behavior = fake.behavior.lock();
            behavior.claims = claims;
            behavior.signed_by_stranger = stranger;
        }
        let store = MemoryStore::beside(&fake);
        let (session, _) = session(&fake, &store);
        let error = session
            .sign_in(fake.browser(Reply::default()))
            .await
            .unwrap_err();
        assert_eq!(error, SignInError::Unverified(reason));
        assert_signed_out(&store, &session).await;
    }
}

#[tokio::test]
async fn a_different_client_or_account_leaves_the_sign_in_as_it_was() {
    let (fake, store, session, _) = signed_in().await;
    let before = (store.account.lock().clone(), store.refresh.lock().clone());

    let other = Reply {
        client_id: Some(Some("app_other")),
        ..Reply::default()
    };
    assert_eq!(
        session.sign_in(fake.browser(other)).await.unwrap_err(),
        SignInError::OtherClient
    );
    fake.behavior.lock().claims = json!({"sub": "user-2"});
    assert_eq!(
        session
            .sign_in(fake.browser(Reply::default()))
            .await
            .unwrap_err(),
        SignInError::OtherAccount
    );

    assert_eq!(
        (store.account.lock().clone(), store.refresh.lock().clone()),
        before
    );
    let status = session.status().await.unwrap();
    assert_eq!(status.state, SignInState::SignedIn);
    session
        .token(None)
        .await
        .expect("the first sign-in still works");
}

#[tokio::test]
async fn a_sign_in_without_plan_use_stays_but_runs_nothing() {
    let fake = FakeOpenAi::start();
    fake.behavior.lock().scopes = "openid profile email offline_access".into();
    let store = MemoryStore::beside(&fake);
    let (session, _) = session(&fake, &store);
    let status = session
        .sign_in(fake.browser(Reply::default()))
        .await
        .unwrap();
    assert_eq!(status.state, SignInState::SignedIn);
    assert!(!status.plan_enabled && !status.plan_stopped);
    assert_eq!(
        session.token(None).await.unwrap_err(),
        SessionError::PlanOff
    );
    assert!(session.models().await.error.is_some());
    assert_eq!(fake.count("/v1/models"), 0);

    // Turning it on asks for consent again, on the same registration.
    fake.behavior.lock().scopes = PLAN_SCOPES.into();
    let status = session
        .sign_in(fake.browser(Reply::default()))
        .await
        .unwrap();
    assert!(status.plan_enabled);
    let query = fake.authorized();
    assert_eq!(query["client_id"], "app_issued");
    assert_eq!(query["prompt"], "consent");
    session.token(None).await.unwrap();
}

#[tokio::test]
async fn the_browser_is_told_how_the_sign_in_really_ended() {
    let told = |fake: &FakeOpenAi, heading: &str| {
        let page = fake.shown();
        assert!(page.contains(heading), "expected {heading:?} in {page}");
        // Neither the code nor a token is in what the browser keeps.
        assert!(!page.contains(MARK), "{page}");
    };

    let fake = FakeOpenAi::start();
    let store = MemoryStore::beside(&fake);
    let (session, _) = session(&fake, &store);
    session
        .sign_in(fake.browser(Reply::default()))
        .await
        .unwrap();
    told(&fake, "<h1>You’re signed in with ChatGPT</h1>");

    // Refused after the browser came back with a genuine code.
    fake.behavior.lock().signed_by_stranger = true;
    session
        .sign_in(fake.browser(Reply::default()))
        .await
        .unwrap_err();
    told(&fake, "<h1>Sign-in didn’t finish</h1>");
    fake.behavior.lock().signed_by_stranger = false;

    let declined = Reply {
        error: Some("access_denied"),
        ..Reply::default()
    };
    session.sign_in(fake.browser(declined)).await.unwrap_err();
    told(&fake, "<h1>Sign-in didn’t finish</h1>");

    fake.behavior.lock().scopes = "openid profile email offline_access".into();
    session
        .sign_in(fake.browser(Reply::default()))
        .await
        .unwrap();
    told(&fake, "<h1>ChatGPT connection succeeded</h1>");
}

#[tokio::test]
async fn one_sign_in_waits_at_a_time_and_cancel_ends_it() {
    let fake = FakeOpenAi::start();
    let store = MemoryStore::beside(&fake);
    let (session, _) = session(&fake, &store);
    let waiting = {
        let session = Arc::clone(&session);
        // A browser the person never comes back from.
        tokio::spawn(async move { session.sign_in(|_| Ok(())).await })
    };
    while session.status().await.unwrap().state != SignInState::SigningIn {
        tokio::task::yield_now().await;
    }
    assert_eq!(
        session.sign_in(|_| Ok(())).await.unwrap_err(),
        SignInError::AlreadyWaiting
    );
    session.cancel_sign_in();
    assert_eq!(waiting.await.unwrap().unwrap_err(), SignInError::Cancelled);
    assert_signed_out(&store, &session).await;
    // The place is free again.
    session
        .sign_in(fake.browser(Reply::default()))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_browser_that_will_not_open_ends_the_attempt() {
    let fake = FakeOpenAi::start();
    let store = MemoryStore::beside(&fake);
    let (session, _) = session(&fake, &store);
    assert_eq!(
        session
            .sign_in(|_| Err(SignInError::NoBrowser))
            .await
            .unwrap_err(),
        SignInError::NoBrowser
    );
    assert_signed_out(&store, &session).await;
}

#[tokio::test]
async fn a_token_serves_until_its_last_minute() {
    let (fake, _, session, clock) = signed_in().await;
    let first = session.token(None).await.unwrap().token;
    clock.advance(3_600 - 61);
    assert_eq!(session.token(None).await.unwrap().token, first);
    assert_eq!(fake.count(TOKEN), 1, "only the code exchange");
    clock.advance(1);
    assert_ne!(session.token(None).await.unwrap().token, first);
    assert_eq!(fake.count(TOKEN), 2);
}

#[tokio::test]
async fn two_callers_at_once_cause_one_refresh() {
    let (fake, _, session, clock) = signed_in().await;
    clock.advance(3_600);
    let (one, two, three) = tokio::join!(
        session.token(None),
        session.token(None),
        session.token(None)
    );
    let one = one.unwrap().token;
    assert_eq!(one, two.unwrap().token);
    assert_eq!(one, three.unwrap().token);
    assert_eq!(fake.count(TOKEN), 2, "the exchange and one refresh");
}

#[tokio::test]
async fn a_new_refresh_token_is_saved_before_its_access_token_is_used() {
    let (fake, store, session, clock) = signed_in().await;
    clock.advance(3_600);
    fake.journal.lock().clear();
    *store.refuses_saves.lock() = true;
    assert!(matches!(
        session.token(None).await.unwrap_err(),
        SessionError::Storage(_)
    ));
    // The renewed token is not lost: the next caller saves it first, and no
    // second refresh spends it.
    *store.refuses_saves.lock() = false;
    session.token(None).await.unwrap();
    assert_eq!(
        *fake.journal.lock(),
        vec![
            format!("POST {TOKEN}"),
            format!("saved {}", fake.current_refresh())
        ]
    );
}

#[tokio::test]
async fn a_stopped_caller_never_loses_the_rotated_token() {
    let (fake, store, session, clock) = signed_in().await;
    clock.advance(3_600);
    {
        // Stop drops the request's future while the refresh is under way.
        let caller = session.token(None);
        tokio::pin!(caller);
        let _ = futures::poll!(caller.as_mut());
    }
    for _ in 0..500 {
        if fake.count(TOKEN) == 2 && *store.refresh.lock() == Some(fake.current_refresh()) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(*store.refresh.lock(), Some(fake.current_refresh()));
    session.token(None).await.unwrap();
    assert_eq!(fake.count(TOKEN), 2, "the dropped caller's refresh served");
}

#[tokio::test]
async fn a_crash_between_the_refresh_and_the_save_ends_in_a_sign_in_not_a_loop() {
    let (fake, store, first_launch, clock) = signed_in().await;
    clock.advance(3_600);
    *store.refuses_saves.lock() = true;
    let _ = first_launch.token(None).await;
    drop(first_launch);
    *store.refuses_saves.lock() = false;

    // The next launch holds the refresh token OpenAI has already replaced.
    let (session, _) = session(&fake, &store);
    assert_eq!(session.status().await.unwrap().state, SignInState::SignedIn);
    let refreshes = fake.count(TOKEN);
    assert_eq!(session.token(None).await.unwrap_err(), SessionError::Ended);
    for _ in 0..3 {
        assert_eq!(session.token(None).await.unwrap_err(), SessionError::Ended);
    }
    assert_eq!(fake.count(TOKEN), refreshes + 1);
    let status = session.status().await.unwrap();
    assert_eq!(status.state, SignInState::SignedOut);
    assert!(status.ended);
    assert_eq!(*store.refresh.lock(), None);
    // The registration is kept for the next sign-in.
    assert_eq!(
        store.account.lock().client_id.as_deref(),
        Some("app_issued")
    );
}

#[tokio::test]
async fn only_a_final_refusal_ends_the_sign_in() {
    for (status, code, ends) in [
        (400, "invalid_grant", true),
        (400, "refresh_token_expired", true),
        (401, "refresh_token_invalidated", true),
        (401, "invalid_client", false),
        (500, "server_error", false),
        (503, "temporarily_unavailable", false),
    ] {
        let (fake, store, session, clock) = signed_in().await;
        clock.advance(3_600);
        fake.behavior.lock().refresh_error = Some((status, code));
        let error = session.token(None).await.unwrap_err();
        assert_eq!(error == SessionError::Ended, ends, "{code}: {error}");
        assert_eq!(store.refresh.lock().is_none(), ends, "{code}");
        if !ends {
            fake.behavior.lock().refresh_error = None;
            session.token(None).await.expect("the sign-in was kept");
        }
    }
}

#[tokio::test]
async fn an_unreachable_openai_keeps_the_sign_in() {
    let (fake, store, _, _) = signed_in().await;
    let nowhere = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}", listener.local_addr().unwrap())
    };
    let offline = super::Session::new(
        wire::Endpoints {
            auth: nowhere.clone(),
            api: nowhere,
        },
        store.clone(),
        Box::new(|| NOW),
    );
    assert_eq!(
        offline.token(None).await.unwrap_err(),
        SessionError::Unreachable
    );
    assert_eq!(*store.refresh.lock(), Some(fake.current_refresh()));
    assert_eq!(offline.status().await.unwrap().state, SignInState::SignedIn);
    // Signing out offline still signs out here, and says what is unknown.
    let signed_out = offline.sign_out().await.unwrap();
    assert!(!signed_out.confirmed);
    assert_eq!(*store.refresh.lock(), None);
}

#[tokio::test]
async fn signing_out_revokes_then_forgets_and_ends_runs() {
    let (fake, store, session, _) = signed_in().await;
    let refresh = fake.current_refresh();
    let run = session.token(None).await.unwrap().generation;

    let signed_out = session.sign_out().await.unwrap();
    assert!(signed_out.confirmed);
    let revoked = fake.with_requests("/revoke", |request| request.body.clone());
    assert_eq!(
        revoked,
        vec![format!(
            "token={refresh}&token_type_hint=refresh_token&client_id=app_issued"
        )]
    );
    assert_eq!(*store.refresh.lock(), None);
    let account = store.account.lock().clone();
    assert_eq!(account.client_id.as_deref(), Some("app_issued"));
    assert!(account.host_id.is_some());
    assert_eq!(account.email, None);
    assert_eq!(
        session.token(Some(run)).await.unwrap_err(),
        SessionError::SignedOut
    );

    // A new sign-in is not the old run's.
    session
        .sign_in(fake.browser(Reply::default()))
        .await
        .unwrap();
    assert_eq!(
        session.token(Some(run)).await.unwrap_err(),
        SessionError::SignedOut
    );
    session.token(None).await.unwrap();
}

#[tokio::test]
async fn a_revocation_openai_does_not_confirm_is_said_so() {
    let (fake, store, session, _) = signed_in().await;
    fake.behavior.lock().revoke_status = 503;
    assert!(!session.sign_out().await.unwrap().confirmed);
    assert!(fake.count("/revoke") > 1, "a server error is tried again");
    assert_eq!(*store.refresh.lock(), None);
}

#[tokio::test]
async fn the_next_launch_is_still_signed_in() {
    let (fake, store, first_launch, _) = signed_in().await;
    first_launch.models().await;
    drop(first_launch);
    let (session, _) = session(&fake, &store);
    let status = session.status().await.unwrap();
    assert_eq!(status.state, SignInState::SignedIn);
    // The access token was in memory only, so the first use renews it.
    session.token(None).await.unwrap();
    assert_eq!(fake.count(TOKEN), 2);
    // The last good model list came back with it, even with OpenAI failing.
    fake.behavior.lock().models = (500, json!({}));
    let list = session.models().await;
    assert_eq!(list.models.len(), 2);
    assert!(list.error.is_some());
}

/// A vault that is locked at launch reads as empty. That must not become a
/// sign-out.
#[tokio::test]
async fn an_unreadable_vault_is_read_again() {
    let (fake, store, _, _) = signed_in().await;
    let refresh = store.refresh.lock().take();
    let (session, _) = session(&fake, &store);
    assert_eq!(
        session.status().await.unwrap().state,
        SignInState::SignedOut
    );
    assert!(store.account.lock().signed_in, "nothing was written");
    *store.refresh.lock() = refresh;
    assert_eq!(session.status().await.unwrap().state, SignInState::SignedIn);
}

#[tokio::test]
async fn the_model_list_keeps_openais_order_and_only_listed_models() {
    let (fake, _, session, _) = signed_in().await;
    let list = session.models().await;
    assert_eq!(list.error, None);
    let names: Vec<_> = list
        .models
        .iter()
        .map(|model| (model.slug.as_str(), model.display_name.as_str()))
        .collect();
    assert_eq!(
        names,
        vec![("gpt-6-sol", "GPT-6 Sol"), ("gpt-6-luna", "GPT-6 Luna")]
    );
    // An unreadable answer keeps the last good list.
    fake.behavior.lock().models = (200, json!({"data": []}));
    let list = session.models().await;
    assert_eq!(list.models.len(), 2);
    assert!(list.error.is_some());
}

#[tokio::test]
async fn a_disconnect_in_chatgpt_shows_as_an_ended_sign_in() {
    let (fake, store, session, _) = signed_in().await;
    fake.disconnect();
    let list = session.models().await;
    assert_eq!(list.error, Some(SessionError::Ended.to_string()));
    assert!(session.status().await.unwrap().ended);
    // The next launch still says that it was OpenAI, until a new sign-in.
    drop(session);
    let (session, _) = super::fake_openai::session(&fake, &store);
    assert!(session.status().await.unwrap().ended);
    assert_eq!(session.token(None).await.unwrap_err(), SessionError::Ended);
    session
        .sign_in(fake.browser(Reply::default()))
        .await
        .unwrap();
    session.sign_out().await.unwrap();
    assert!(!session.status().await.unwrap().ended);
    assert_eq!(
        session.token(None).await.unwrap_err(),
        SessionError::SignedOut
    );
}

#[tokio::test]
async fn plan_use_that_openai_takes_back_is_told_from_one_never_allowed() {
    let (fake, store, session, clock) = signed_in().await;
    clock.advance(3_600);
    fake.behavior.lock().scopes = "openid profile email offline_access".into();
    for _ in 0..2 {
        assert_eq!(
            session.token(None).await.unwrap_err(),
            SessionError::PlanStopped
        );
    }
    // A restart keeps the answer.
    drop(session);
    let (session, _) = super::fake_openai::session(&fake, &store);
    let status = session.status().await.unwrap();
    assert_eq!(status.state, SignInState::SignedIn);
    assert!(status.plan_stopped && !status.plan_enabled && !status.ended);

    // Signing in again without allowing it is the person's own choice.
    let status = session
        .sign_in(fake.browser(Reply::default()))
        .await
        .unwrap();
    assert!(!status.plan_enabled && !status.plan_stopped);
    assert_eq!(
        session.token(None).await.unwrap_err(),
        SessionError::PlanOff
    );

    fake.behavior.lock().scopes = PLAN_SCOPES.into();
    let status = session
        .sign_in(fake.browser(Reply::default()))
        .await
        .unwrap();
    assert!(status.plan_enabled && !status.plan_stopped);
}

/// The two addresses OpenAI's discovery document names receive a token or
/// decide which tokens are genuine, so neither may be another server's.
#[test]
fn published_addresses_must_be_on_the_sign_in_server() {
    let endpoints = wire::Endpoints::default();
    assert_eq!(
        endpoints.on_auth_server("https://auth.openai.com/api/accounts/oauth/revoke"),
        Some("https://auth.openai.com/api/accounts/oauth/revoke".to_string())
    );
    for elsewhere in [
        "http://auth.openai.com/revoke",
        "https://auth.openai.com.example.test/revoke",
        "https://auth.openai.com:8443/revoke",
        "https://auth.openai.com@example.test/revoke",
        "https://person@auth.openai.com/revoke",
        "https://api.openai.com/revoke",
        "/revoke",
    ] {
        assert_eq!(endpoints.on_auth_server(elsewhere), None, "{elsewhere}");
    }
}

#[test]
fn the_default_addresses_are_openais() {
    let endpoints = wire::Endpoints::default();
    assert_eq!(
        endpoints.token(),
        "https://auth.openai.com/api/accounts/oauth/token"
    );
    assert_eq!(endpoints.api, "https://api.openai.com/v1");
}

/// A redirect would carry the refresh token or the access token to whatever
/// address it names.
#[tokio::test]
async fn no_redirect_is_followed_with_a_token() {
    let (fake, _, session, clock) = signed_in().await;
    let bait = FakeOpenAi::start();
    fake.behavior.lock().redirect = Some(bait.origin.clone());
    assert!(session.models().await.error.is_some());
    clock.advance(3_600);
    assert!(session.token(None).await.is_err());
    assert!(!session.sign_out().await.unwrap().confirmed);
    assert!(bait.journal.lock().is_empty());
}

#[test]
fn the_window_cannot_name_a_chatgpt_credential() {
    for name in ["chatgpt", "ChatGPT", " chatgpt::refresh_token"] {
        assert!(super::owns_credential(name), "{name}");
    }
    assert!(super::REFRESH_TOKEN_SLOT.starts_with(super::PROVIDER_ID));
    assert!(!super::owns_credential("openai"));
    assert_eq!(
        crate::commands::settings::stored_provider_key(super::PROVIDER_ID),
        Ok(None)
    );
}

#[test]
fn signing_out_forgets_everything_but_the_registration() {
    let mut account = Account {
        host_id: Some("h".into()),
        client_id: Some("c".into()),
        account_id: Some("a".into()),
        email: Some("e".into()),
        signed_in: true,
        plan_enabled: true,
        stopped_by_openai: true,
        models: vec![wire::PlanModel {
            slug: "s".into(),
            display_name: "S".into(),
        }],
    };
    account.forget_sign_in();
    assert_eq!(
        account,
        Account {
            host_id: Some("h".into()),
            client_id: Some("c".into()),
            account_id: Some("a".into()),
            ..Account::default()
        }
    );
    // The store reads back what it wrote, and an older file with fewer
    // fields still opens.
    let saved = serde_json::to_vec(&account).unwrap();
    assert_eq!(serde_json::from_slice::<Account>(&saved).unwrap(), account);
    assert_eq!(
        serde_json::from_str::<Account>("{}").unwrap(),
        Account::default()
    );
    let store = MemoryStore::default();
    store.save_account(&account).unwrap();
    assert_eq!(store.account().unwrap(), account);
}

#[test]
fn an_unknown_token_error_is_never_quoted() {
    for body in [
        json!({"error": format!("{MARK}-echo")}),
        json!({"error": {"code": format!("{MARK}-echo")}}),
        json!(format!("{MARK}-echo")),
    ] {
        assert_eq!(
            wire::auth_error_code(body.to_string().as_bytes()),
            "unrecognized error"
        );
    }
    assert_eq!(
        wire::auth_error_code(br#"{"error":{"code":"refresh_token_reused"}}"#),
        "refresh_token_reused"
    );
}
