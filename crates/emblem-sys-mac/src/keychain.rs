//! The keychain of the vault (P4, ADR-005, decisions 1 to 3): one `kSecClassInternetPassword` item
//! per saved sign-in (server = host, port when not the default, protocol HTTP or HTTPS,
//! authentication type HTML form, account = username, label `Emblem`, comment = last used in Unix
//! seconds). Every query carries the label; a list asks for attributes only, and one secret is read
//! per call.
//!
//! - **The real world** uses the login keychain (`Location::Login`).
//! - **Every test world** uses a file keychain in its own folder (`Location::File`), searched
//!   only through `kSecMatchSearchList` / `kSecUseKeychain`, never shown in a prompt. A test world
//!   never falls back to the login keychain (R9).
//!
//! Errors carry an `OSStatus` at most, never a site, a username or a password.
//!
//! P4 Task 0: the shape only; every call answers `Unavailable` and touches no keychain (Stream A).

use std::path::PathBuf;

use emblem_domain::vault::Site;
use emblem_primitives::{Secret, Username};

/// Which keychain, and the label its items carry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Location {
    /// The person's login keychain (the real world only).
    Login { label: String },
    /// A file keychain at `path` (a test world's `<world folder>/vault/emblem-test.keychain-db`).
    File { path: PathBuf, label: String },
}

/// Why a keychain call failed. No user data: an `OSStatus` at most.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum KeychainError {
    #[error("no such item")]
    NotFound,
    #[error("the person said no")]
    Denied,
    #[error("the keychain would have asked")]
    WouldPrompt,
    #[error("no keychain here")]
    Unavailable,
    #[error("keychain error {0}")]
    Os(i32),
}

/// One item's attributes, never its password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeychainItem {
    pub site: Site,
    pub user: Username,
    pub last_used_s: Option<u64>,
}

/// An open keychain. Task 0: none can be opened.
#[derive(Debug)]
pub struct Keychain {
    _not_built: (),
}

impl Keychain {
    /// Opens (a test world: creates) the keychain at `location`. Task 0: `Unavailable`.
    pub fn open(_location: Location) -> Result<Keychain, KeychainError> {
        Err(KeychainError::Unavailable)
    }

    /// Every item with the label: attributes only, no prompt.
    pub fn list(&self) -> Result<Vec<KeychainItem>, KeychainError> {
        Err(KeychainError::Unavailable)
    }

    /// One item's password. `quiet`: never a prompt (`kSecUseAuthenticationUIFail`): `WouldPrompt`
    /// instead.
    pub fn read(
        &self,
        _site: &Site,
        _user: &Username,
        _quiet: bool,
    ) -> Result<Secret, KeychainError> {
        Err(KeychainError::Unavailable)
    }

    /// Updates the item for (`site`, `user`), or adds it.
    pub fn save(
        &self,
        _site: &Site,
        _user: &Username,
        _secret: &Secret,
        _last_used_s: Option<u64>,
    ) -> Result<(), KeychainError> {
        Err(KeychainError::Unavailable)
    }

    /// Sets the item's last-used time.
    pub fn touch(&self, _site: &Site, _user: &Username, _at_s: u64) -> Result<(), KeychainError> {
        Err(KeychainError::Unavailable)
    }

    pub fn delete(&self, _site: &Site, _user: &Username) -> Result<(), KeychainError> {
        Err(KeychainError::Unavailable)
    }

    /// The items another app labelled `label` (Search's import: `Search`), attributes only.
    pub fn list_foreign(&self, _label: &str) -> Result<Vec<KeychainItem>, KeychainError> {
        Err(KeychainError::Unavailable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_opens_in_task_0() {
        let got = Keychain::open(Location::File {
            path: PathBuf::from("/nonexistent/emblem-test.keychain-db"),
            label: "Emblem".to_owned(),
        });
        assert_eq!(got.err(), Some(KeychainError::Unavailable));
        assert_eq!(
            KeychainError::Os(-25300).to_string(),
            "keychain error -25300"
        );
    }
}
