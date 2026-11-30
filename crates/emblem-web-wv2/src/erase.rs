//! Erasing WebView2 profile data stores when a profile or space is deleted (Plan Decision 9,
//! `Effect::EraseStore`).
//!
//! `StoreKey::World` ("Default") is never erased. Non-world stores map to dedicated WebView2
//! profile names (`emblem-profile-<id>` / `emblem-space-<id>-<n>`) under
//! `<profile_dir>\WebView2\EBWebView\<profile_name>`.
//!
//! Erasure clears live WebView2 profiles via `ICoreWebView2Profile2::ClearBrowsingDataAll` and
//! `ICoreWebView2Profile8::Delete` when a controller handle is available, removes the profile
//! directory on disk (refusing symlinks and any path outside `EBWebView`), and records any
//! directory still locked by WebView2 in `<profile_dir>\pending-erase-wv2.txt` so the next launch
//! sweeps it cleanly before WebView2 opens it.

#![allow(unsafe_code)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use emblem_primitives::StoreKey;
use webview2_com::ClearBrowsingDataCompletedHandler;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2, ICoreWebView2_13, ICoreWebView2Profile2, ICoreWebView2Profile8,
};
use windows::core::Interface;

use crate::{env, wv};

const PENDING_FILE: &str = "pending-erase-wv2.txt";

/// Validates that `name` is an Emblem-created non-default WebView2 profile folder name
/// (`emblem-profile-*` or `emblem-space-*`, ASCII `[A-Za-z0-9_-]` only, never `Default`, never
/// containing path separators or `..`).
pub(crate) fn is_erasable_profile_name(name: &str) -> bool {
    (name.starts_with("emblem-profile-") || name.starts_with("emblem-space-"))
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// Resolves `<profile_dir>\WebView2\EBWebView\<name>` if and only if `name` is an erasable
/// Emblem profile name (never `Default`, never escaping `EBWebView`).
pub(crate) fn profile_folder(profile_dir: &Path, profile_name: &str) -> Option<PathBuf> {
    if !is_erasable_profile_name(profile_name) {
        return None;
    }
    Some(
        env::user_data_dir(profile_dir)
            .join("EBWebView")
            .join(profile_name),
    )
}

/// Attempts to delete the WebView2 profile folder for `profile_name` on disk. Returns `true` if
/// the folder is gone (or never existed) and `false` if removal failed (e.g., locked by Chromium).
pub(crate) fn remove_profile_folder(profile_dir: &Path, profile_name: &str) -> bool {
    let Some(folder) = profile_folder(profile_dir, profile_name) else {
        return true;
    };
    let meta = match std::fs::symlink_metadata(&folder) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return true,
        Err(_) => return false,
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        wv::report(&format!(
            "refusing to erase non-directory or symlink WebView2 profile: {}",
            folder.display()
        ));
        return true;
    }
    std::fs::remove_dir_all(&folder).is_ok()
}

/// Requests asynchronous deletion/clearing of a live `ICoreWebView2`'s profile via WebView2 COM
/// (`ICoreWebView2_13::Profile` -> `ICoreWebView2Profile2::ClearBrowsingDataAll` +
/// `ICoreWebView2Profile8::Delete`).
pub(crate) fn request_live_profile_erase(webview: &ICoreWebView2) {
    let Ok(wv13) = webview.cast::<ICoreWebView2_13>() else {
        return;
    };
    // SAFETY: queries `ICoreWebView2Profile` from a live `ICoreWebView2_13` on the UI thread.
    let Ok(profile) = (unsafe { wv13.Profile() }) else {
        return;
    };
    if let Ok(p2) = profile.cast::<ICoreWebView2Profile2>() {
        let handler = ClearBrowsingDataCompletedHandler::create(Box::new(|res| {
            wv::guard(|| {
                if let Err(e) = res {
                    wv::report(&format!("ClearBrowsingDataAll failed: {e}"));
                }
            });
            Ok(())
        }));
        // SAFETY: clears browsing data on live `ICoreWebView2Profile2` with guarded handler.
        let _ok = unsafe { p2.ClearBrowsingDataAll(&handler) };
    }
    if let Ok(p8) = profile.cast::<ICoreWebView2Profile8>() {
        // SAFETY: marks the non-default profile for deletion once its views close.
        let _ok = unsafe { p8.Delete() };
    }
}

/// Manages pending WebView2 profile erasures for one world.
pub(crate) struct Erasures {
    profile_dir: PathBuf,
    pending: BTreeSet<String>,
}

impl Erasures {
    /// Loads `<profile_dir>\pending-erase-wv2.txt` and immediately sweeps any queued profile
    /// folders before WebView2 opens them (called at `WvEngine::new`).
    pub(crate) fn sweep_at_start(profile_dir: PathBuf) -> Erasures {
        let mut erasures = Erasures {
            profile_dir,
            pending: BTreeSet::new(),
        };
        let list_path = erasures.list_path();
        if let Ok(text) = std::fs::read_to_string(&list_path) {
            for line in text.lines().map(str::trim) {
                if is_erasable_profile_name(line) {
                    erasures.pending.insert(line.to_owned());
                }
            }
        }
        erasures.sweep();
        erasures
    }

    /// Starts erasing `key` (returns `Err` for `StoreKey::World`, matching `emblem-web-wk`).
    pub(crate) fn erase(&mut self, key: &StoreKey) -> Result<(), crate::WebError> {
        if matches!(key, StoreKey::World) {
            return Err(crate::WebError::new(
                "the world's own data store is never erased",
            ));
        }
        let name = env::profile_name_for(key);
        if !is_erasable_profile_name(&name) {
            return Ok(());
        }
        self.pending.insert(name);
        self.sweep();
        Ok(())
    }

    /// Cancels a queued erasure when a view is created on `key` again (e.g. a reused space id).
    pub(crate) fn cancel(&mut self, key: &StoreKey) {
        if matches!(key, StoreKey::World) {
            return;
        }
        let name = env::profile_name_for(key);
        if self.pending.remove(&name) {
            self.save_pending();
        }
    }

    /// Retries removing all queued profile folders and persists any still-locked names.
    pub(crate) fn sweep(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let mut still = BTreeSet::new();
        for name in &self.pending {
            if !remove_profile_folder(&self.profile_dir, name) {
                still.insert(name.clone());
            }
        }
        self.pending = still;
        self.save_pending();
    }

    fn list_path(&self) -> PathBuf {
        self.profile_dir.join(PENDING_FILE)
    }

    fn save_pending(&self) {
        let path = self.list_path();
        if self.pending.is_empty() {
            let _gone = std::fs::remove_file(&path);
            return;
        }
        let mut body = String::new();
        for name in &self.pending {
            body.push_str(name);
            body.push('\n');
        }
        let _ok = std::fs::write(&path, body);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_primitives::{ProfileId, SpaceId};

    #[test]
    fn world_default_and_traversal_names_are_never_erasable() {
        assert!(!is_erasable_profile_name("Default"));
        assert!(!is_erasable_profile_name(""));
        assert!(!is_erasable_profile_name("../emblem-profile-p2"));
        assert!(!is_erasable_profile_name("emblem-profile-p2/sub"));
        assert!(!is_erasable_profile_name(r"emblem-profile-p2\sub"));
        assert!(is_erasable_profile_name("emblem-profile-p2"));
        assert!(is_erasable_profile_name("emblem-space-p2-3"));
    }

    #[test]
    fn erase_removes_profile_folder_and_leaves_default_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let default_dir = env::user_data_dir(dir.path())
            .join("EBWebView")
            .join("Default");
        std::fs::create_dir_all(&default_dir).unwrap();
        std::fs::write(default_dir.join("keep.dat"), b"world").unwrap();

        let p2 = ProfileId::parse("p2").unwrap();
        let p2_key = StoreKey::Profile(p2.clone());
        let p2_dir = profile_folder(dir.path(), &env::profile_name_for(&p2_key)).unwrap();
        std::fs::create_dir_all(&p2_dir).unwrap();
        std::fs::write(p2_dir.join("cookies.db"), b"secret").unwrap();

        let s_key = StoreKey::Space(p2, SpaceId::from_raw(2));
        let s_dir = profile_folder(dir.path(), &env::profile_name_for(&s_key)).unwrap();
        std::fs::create_dir_all(&s_dir).unwrap();
        std::fs::write(s_dir.join("cookies.db"), b"space").unwrap();

        let mut erasures = Erasures::sweep_at_start(dir.path().to_path_buf());
        assert!(erasures.erase(&StoreKey::World).is_err());
        assert!(default_dir.join("keep.dat").is_file());

        assert!(erasures.erase(&p2_key).is_ok());
        assert!(!p2_dir.exists());
        assert!(default_dir.join("keep.dat").is_file());

        assert!(erasures.erase(&s_key).is_ok());
        assert!(!s_dir.exists());
        assert!(!dir.path().join(PENDING_FILE).exists());

        // Cancelling a pending entry removes it from memory and disk.
        let p4 = ProfileId::parse("p4").unwrap();
        let p4_key = StoreKey::Profile(p4);
        erasures.pending.insert(env::profile_name_for(&p4_key));
        erasures.save_pending();
        assert!(dir.path().join(PENDING_FILE).exists());
        erasures.cancel(&p4_key);
        assert!(!dir.path().join(PENDING_FILE).exists());
    }

    #[test]
    fn sweep_at_start_cleans_valid_entries_and_ignores_bogus_lines() {
        let dir = tempfile::tempdir().unwrap();
        let keep = dir.path().join("keep.txt");
        std::fs::write(&keep, b"mine").unwrap();
        let p3_dir = profile_folder(dir.path(), "emblem-profile-p3").unwrap();
        std::fs::create_dir_all(&p3_dir).unwrap();
        std::fs::write(p3_dir.join("data"), b"gone").unwrap();

        std::fs::write(
            dir.path().join(PENDING_FILE),
            "Default\n../keep.txt\n\nemblem-profile-p3\n",
        )
        .unwrap();

        let _erasures = Erasures::sweep_at_start(dir.path().to_path_buf());
        assert!(!p3_dir.exists());
        assert!(keep.is_file());
        assert!(!dir.path().join(PENDING_FILE).exists());
    }
}
