//! Password import contract on Windows (W5).

use std::path::PathBuf;

use crate::keychain::{Keychain, KeychainError, KeychainItem};

pub const SEARCH_LABEL: &str = "Search";

pub fn items(_keychain: &Keychain, _label: &str) -> Result<Vec<KeychainItem>, KeychainError> {
    Err(KeychainError::Unavailable)
}

pub fn choose_csv(_message: &str, done: impl FnOnce(Option<PathBuf>) + 'static) {
    done(None);
}
