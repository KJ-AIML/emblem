//! Windows Credential Manager vault contract (W5 implements CredMan + DPAPI file store).

use std::path::PathBuf;

use emblem_domain::vault::Site;
use emblem_primitives::{Secret, Username};

pub const LABEL: &str = "Emblem";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Location {
    Login { label: String },
    File { path: PathBuf, label: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum KeychainError {
    #[error("no such item")]
    NotFound,
    #[error("the person said no")]
    Denied,
    #[error("the keychain would have asked")]
    WouldPrompt,
    #[error("no credential store here yet (P7 W5)")]
    Unavailable,
    #[error("saved already")]
    Duplicate,
    #[error("credential store error {0}")]
    Os(i32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeychainItem {
    pub site: Site,
    pub user: Username,
    pub last_used_s: Option<u64>,
}

#[derive(Debug)]
pub struct Keychain;

impl Keychain {
    pub fn open(_location: Location) -> Result<Keychain, KeychainError> {
        Err(KeychainError::Unavailable)
    }

    pub fn list(&self) -> Result<Vec<KeychainItem>, KeychainError> {
        Err(KeychainError::Unavailable)
    }

    pub fn read(
        &self,
        _site: &Site,
        _user: &Username,
        _quiet: bool,
    ) -> Result<Secret, KeychainError> {
        Err(KeychainError::Unavailable)
    }

    pub fn read_labelled(
        &self,
        _label: &str,
        _site: &Site,
        _user: &Username,
        _quiet: bool,
    ) -> Result<Secret, KeychainError> {
        Err(KeychainError::Unavailable)
    }

    pub fn add(
        &self,
        _site: &Site,
        _user: &Username,
        _secret: &Secret,
        _last_used_s: Option<u64>,
    ) -> Result<(), KeychainError> {
        Err(KeychainError::Unavailable)
    }

    pub fn replace(
        &self,
        _site: &Site,
        _user: &Username,
        _secret: &Secret,
        _last_used_s: Option<u64>,
    ) -> Result<(), KeychainError> {
        Err(KeychainError::Unavailable)
    }

    pub fn touch(&self, _site: &Site, _user: &Username, _at_s: u64) -> Result<(), KeychainError> {
        Err(KeychainError::Unavailable)
    }

    pub fn delete(&self, _site: &Site, _user: &Username) -> Result<(), KeychainError> {
        Err(KeychainError::Unavailable)
    }
}
