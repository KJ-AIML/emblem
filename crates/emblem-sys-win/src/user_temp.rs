//! Per-user temporary folder on Windows.

use std::path::PathBuf;

/// Returns the per-user temporary directory (`%TEMP%` / `%TMP%`).
pub fn user_temp_dir() -> Option<PathBuf> {
    let dir = std::env::temp_dir();
    (!dir.as_os_str().is_empty()).then_some(dir)
}
