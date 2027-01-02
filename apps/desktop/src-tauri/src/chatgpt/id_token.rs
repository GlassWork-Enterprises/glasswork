//! Checks an ID token before GlassWork believes who signed in: the signature
//! against OpenAI's published keys, then issuer, audience, expiry and nonce.
//! The token itself is not kept.

use base64::Engine;
use ring::signature::{RsaPublicKeyComponents, RSA_PKCS1_2048_8192_SHA256};
use serde::Deserialize;
use serde_json::Value;

/// How far this computer's clock may run ahead of OpenAI's.
const CLOCK_LEEWAY_SECS: i64 = 60;

#[derive(Deserialize)]
pub(super) struct Keys {
    keys: Vec<Key>,
}

#[derive(Deserialize)]
struct Key {
    kty: String,
    #[serde(default)]
    kid: Option<String>,
    #[serde(default)]
    alg: Option<String>,
    #[serde(default, rename = "use")]
    purpose: Option<String>,
    #[serde(default)]
    n: Option<String>,
    #[serde(default)]
    e: Option<String>,
}

#[derive(Deserialize)]
struct Header {
    alg: String,
    #[serde(default)]
    kid: Option<String>,
}

pub(super) struct Identity {
    /// OpenAI's id for the account (`sub`).
    pub(super) account_id: String,
    pub(super) email: Option<String>,
}

/// What the token must say to belong to this sign-in.
pub(super) struct Expected<'a> {
    pub(super) client_id: &'a str,
    pub(super) nonce: &'a str,
    pub(super) now: i64,
}

/// The identity a genuine token names, or the check it failed. The reason
/// never quotes the token.
pub(super) fn verify(
    token: &str,
    keys: &Keys,
    expected: &Expected<'_>,
) -> Result<Identity, &'static str> {
    let mut parts = token.split('.');
    let (Some(header), Some(payload), Some(signature), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err("it is not a signed token");
    };
    let signed = &token[..header.len() + 1 + payload.len()];
    let header: Header = decoded_json(header).ok_or("its header is unreadable")?;
    if header.alg != "RS256" {
        return Err("it uses an unexpected signature type");
    }
    let signature = decoded(signature).ok_or("its signature is unreadable")?;
    let genuine = keys
        .keys
        .iter()
        .filter(|key| {
            key.kty == "RSA"
                && key.alg.as_deref().is_none_or(|alg| alg == "RS256")
                && key
                    .purpose
                    .as_deref()
                    .is_none_or(|purpose| purpose == "sig")
                && (header.kid.is_none() || key.kid == header.kid)
        })
        .filter_map(|key| {
            Some(RsaPublicKeyComponents {
                n: decoded(key.n.as_deref()?)?,
                e: decoded(key.e.as_deref()?)?,
            })
        })
        .any(|key| {
            key.verify(&RSA_PKCS1_2048_8192_SHA256, signed.as_bytes(), &signature)
                .is_ok()
        });
    if !genuine {
        return Err("its signature is not OpenAI's");
    }

    let claims: Value = decoded_json(payload).ok_or("its contents are unreadable")?;
    if claims["iss"] != super::wire::ISSUER {
        return Err("another service issued it");
    }
    if !names_audience(&claims, expected.client_id) {
        return Err("it was issued for another app");
    }
    let expires = claims["exp"].as_i64().ok_or("it has no expiry")?;
    if expires.saturating_add(CLOCK_LEEWAY_SECS) <= expected.now {
        return Err("it has expired. Check that this computer's clock is right");
    }
    if claims["nonce"] != expected.nonce {
        return Err("it belongs to another sign-in");
    }
    let account_id = claims["sub"]
        .as_str()
        .filter(|sub| !sub.is_empty())
        .ok_or("it names no account")?;
    Ok(Identity {
        account_id: account_id.to_string(),
        email: claims["email"].as_str().map(str::to_string),
    })
}

/// `aud` is one client id, or a list that holds ours and, when it names more
/// than one app, an `azp` that is ours (OpenID Connect Core 3.1.3.7).
fn names_audience(claims: &Value, client_id: &str) -> bool {
    match &claims["aud"] {
        Value::String(audience) => audience == client_id,
        Value::Array(audiences) => {
            audiences.iter().any(|audience| audience == client_id)
                && (audiences.len() == 1 || claims["azp"] == client_id)
        }
        _ => false,
    }
}

fn decoded(part: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(part)
        .ok()
}

fn decoded_json<T: serde::de::DeserializeOwned>(part: &str) -> Option<T> {
    serde_json::from_slice(&decoded(part)?).ok()
}
