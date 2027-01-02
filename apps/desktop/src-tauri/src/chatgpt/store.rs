//! What a ChatGPT sign-in leaves on this device. The refresh token has its
//! own slot in the credential store. Everything else (client id, host id,
//! account id, email, model list) is a private file beside that store, so
//! reading who is signed in never touches the token.

use super::wire::PlanModel;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// The credential-store slot of the refresh token.
pub(crate) const REFRESH_TOKEN_SLOT: &str = "chatgpt::refresh_token";
/// GlassWork Dev keeps its token in its own vault, so its account needs its
/// own file: with one between them, each would show the other's sign-in.
const ACCOUNT_FILE: &str = if crate::identity::DEVELOPMENT {
    "chatgpt-dev.json"
} else {
    "chatgpt.json"
};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Account {
    /// `urn:uuid:…`, made once for this device. Survives a sign-out.
    pub(super) host_id: Option<String>,
    /// The id OpenAI issued at the first sign-in. Survives a sign-out.
    pub(super) client_id: Option<String>,
    /// The account that client id belongs to. Survives a sign-out.
    pub(super) account_id: Option<String>,
    pub(super) email: Option<String>,
    pub(super) signed_in: bool,
    /// Whether the person let GlassWork use their plan.
    pub(super) plan_enabled: bool,
    /// OpenAI ended the sign-in, or took plan use back, and the person has
    /// not signed in or out since. Kept, so a restart still says who did it.
    pub(super) stopped_by_openai: bool,
    /// The last good model list.
    pub(super) models: Vec<PlanModel>,
}

impl Account {
    /// Keep only what the next sign-in reuses.
    pub(super) fn forget_sign_in(&mut self) {
        *self = Self {
            host_id: self.host_id.take(),
            client_id: self.client_id.take(),
            account_id: self.account_id.take(),
            ..Self::default()
        };
    }
}

pub(crate) trait Store: Send + Sync {
    fn account(&self) -> Result<Account, String>;
    fn save_account(&self, account: &Account) -> Result<(), String>;
    fn refresh_token(&self) -> Result<Option<String>, String>;
    fn save_refresh_token(&self, token: &str) -> Result<(), String>;
    fn delete_refresh_token(&self) -> Result<(), String>;
}

/// This device's real store.
pub(crate) struct DeviceStore;

impl DeviceStore {
    fn account_file() -> Result<PathBuf, String> {
        crate::storage::keychain::storage_dir()
            .map(|dir| dir.join(ACCOUNT_FILE))
            .map_err(|error| error.to_string())
    }
}

impl Store for DeviceStore {
    fn account(&self) -> Result<Account, String> {
        let path = Self::account_file()?;
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Account::default())
            }
            Err(error) => return Err(error.to_string()),
        };
        Ok(serde_json::from_slice(&bytes).unwrap_or_else(|_| {
            tracing::warn!("The saved ChatGPT account file is damaged; signing in replaces it.");
            Account::default()
        }))
    }

    fn save_account(&self, account: &Account) -> Result<(), String> {
        let bytes = serde_json::to_vec(account).map_err(|error| error.to_string())?;
        crate::utils::atomic_file::write_private_file_atomically(&Self::account_file()?, &bytes)
            .map_err(|error| error.to_string())
    }

    fn refresh_token(&self) -> Result<Option<String>, String> {
        crate::storage::keychain::get_api_key(REFRESH_TOKEN_SLOT).map_err(|error| error.to_string())
    }

    fn save_refresh_token(&self, token: &str) -> Result<(), String> {
        crate::storage::keychain::set_api_key(REFRESH_TOKEN_SLOT, token)
            .map_err(|error| error.to_string())
    }

    fn delete_refresh_token(&self) -> Result<(), String> {
        crate::storage::keychain::delete_api_key(REFRESH_TOKEN_SLOT)
            .map_err(|error| error.to_string())
    }
}
