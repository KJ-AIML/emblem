//! The throwaway file keychain of the live suite (P4 decision 3, ADR-005 decision 3): a keychain
//! file made with a fixed throwaway password in a folder the caller owns, opened and unlocked with
//! that password, and deleted by its exact path. Queries reach it only through
//! `kSecMatchSearchList` / `kSecUseKeychain` (`keychain.rs`), never through the user's search
//! list.
//!
//! **No non-deprecated API makes or opens a file keychain** (`SecKeychainCreate`,
//! `SecKeychainOpen`, `SecKeychainUnlock`, `SecKeychainDelete`, `SecAccessCreate`), and the one
//! way to ask a legacy keychain never to show a prompt is `kSecUseAuthenticationUIFail`
//! (deprecated in favour of an `LAContext`, which the legacy keychain's access-list prompt does not
//! read). Every deprecated name of the crate is in the one module `old` below, under the one
//! `#[allow(deprecated)]` the P4 controller authorised (ruling 2a); nothing else in the crate
//! names one.
//!
//! **Where it is used (the search-list evidence, `tests/vault.rs`):** making, opening, filling,
//! reading and deleting a file keychain this way leaves the user's keychain search list
//! (`security list-keychains -d user`) exactly as it was, read before, while the file exists, and
//! after (measured 2026-11-23). So every test world keeps its passwords in a file keychain in its
//! own folder (`apps/emblem` `vault::backend`), as ADR-005 decision 3 says, and the live suite makes
//! one in a temp folder and deletes it by its exact path.

#![allow(unsafe_code)]

use std::ffi::{CString, c_void};
use std::path::Path;
use std::ptr::NonNull;

use objc2_core_foundation::{CFArray, CFRetained, CFString, CFType};
use objc2_security::{SecAccess, SecKeychain, errSecDuplicateKeychain, errSecSuccess};

use crate::keychain::{KeychainError, status_error};

/// The fixed throwaway password of every file keychain this crate makes. It guards nothing: the
/// file holds throwaway test items only.
pub const TEST_KEYCHAIN_PASSWORD: &str = "emblem-throwaway-keychain";

/// An open file keychain. `SecKeychainRef` is a CoreFoundation object: it may be retained,
/// released and passed to the Security framework from any thread; the keychain's own calls are
/// serialized by the `Mutex` in `keychain::Keychain`.
pub(crate) struct FileKeychain(pub(crate) CFRetained<SecKeychain>);

// SAFETY: a `SecKeychainRef` is a reference-counted CoreFoundation object whose retain and release
// are atomic; every use of it goes through `keychain::Keychain`'s `Mutex`, so no two threads call
// the Security framework with it at the same time.
unsafe impl Send for FileKeychain {}

/// Opens the file keychain at `path`, making it (and its folder) first when there is none, and
/// unlocks it with the throwaway password.
pub(crate) fn open_or_create(path: &Path) -> Result<FileKeychain, KeychainError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|_| KeychainError::Unavailable)?;
    }
    let c_path = c_path(path)?;
    no_prompt(|| {
        if !path.exists() {
            match old::create(&c_path) {
                Ok(made) => {
                    // Made unlocked; unlocked again with the throwaway password all the same, so
                    // nothing later can find it locked and ask for that password.
                    old::unlock(&made)?;
                    return Ok(FileKeychain(made));
                }
                // Made by another thread in between: open it as below.
                Err(KeychainError::Os(s)) if s == errSecDuplicateKeychain => {}
                Err(e) => return Err(e),
            }
        }
        let opened = old::open(&c_path)?;
        old::unlock(&opened)?;
        Ok(FileKeychain(opened))
    })
}

/// Deletes the file keychain at `path` (the Security framework's delete, which also takes it off
/// any search list it is on), then the file itself if it is still there. Only that one path is
/// touched.
pub fn delete(path: &Path) -> Result<(), KeychainError> {
    if !path.exists() {
        return Ok(());
    }
    let c_path = c_path(path)?;
    let deleted = no_prompt(|| {
        let opened = old::open(&c_path)?;
        old::delete(&opened)
    });
    if path.exists() {
        std::fs::remove_file(path).map_err(|_| KeychainError::Unavailable)?;
    }
    deleted
}

/// `kSecUseAuthenticationUIFail`: the value of `kSecUseAuthenticationUI` that makes a call fail
/// with `errSecInteractionNotAllowed` instead of showing a prompt (`Keychain::read(quiet: true)`).
pub(crate) fn ui_fail() -> &'static CFString {
    old::ui_fail()
}

thread_local! {
    /// This thread is inside `no_prompt` already: the switch is off, and the lock is held.
    static INSIDE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The one lock of the process's interaction switch (V-L2): `no_prompt` holds it exclusively
/// while the switch is off; every keychain call that may show the system's prompt (the real
/// world's own read, save, touch, delete and list: `may_prompt`) holds it shared, so it never runs
/// while another thread has the switch off under it (its prompt would be refused for nothing).
static SWITCH: std::sync::RwLock<()> = std::sync::RwLock::new(());

/// Puts the switch back as it was before `no_prompt` turned it off, and this thread outside, even
/// when the call panics (V-L1): a panic in CF or objc2 code must not leave the process's keychain
/// interaction off for the rest of the run.
struct PutBack {
    before: bool,
}

impl Drop for PutBack {
    fn drop(&mut self) {
        INSIDE.with(|i| i.set(false));
        old::set_interaction_allowed(self.before);
    }
}

/// Runs `call` with the process's keychain user interaction turned off
/// (`SecKeychainSetUserInteractionAllowed(false)`, then the earlier state again), so that it can
/// never show a dialog: what would have asked answers an error instead. Every call on a file
/// keychain and every quiet read goes through here.
///
/// Why: the legacy keychain's access-list confirmation ("… wants to use your confidential
/// information …") does NOT read `kSecUseAuthenticationUIFail`; it reads this switch (P4 incident
/// 2026-11-23: a live-suite quiet read of an item trusting no app showed that dialog on the owner's
/// screen). **Fail closed:** the switch is read back after it is turned off, and if it still allows
/// interaction the call is not made (`WouldPrompt`). The switch is the process's, so these calls
/// hold `SWITCH` exclusively (one at a time, and no `may_prompt` call meanwhile); a call inside
/// one (on the same thread) just runs. The earlier state comes back on return and on a panic
/// (`PutBack`).
pub(crate) fn no_prompt<R>(
    call: impl FnOnce() -> Result<R, KeychainError>,
) -> Result<R, KeychainError> {
    if INSIDE.with(std::cell::Cell::get) {
        return call();
    }
    let _held = SWITCH
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _put_back = PutBack {
        before: old::interaction_allowed(),
    };
    old::set_interaction_allowed(false);
    if old::interaction_allowed() {
        return Err(KeychainError::WouldPrompt);
    }
    INSIDE.with(|i| i.set(true));
    call()
}

/// Runs `call`, a keychain call that may show the system's prompt (the real world's own calls),
/// with `SWITCH` held shared: never while another thread is inside `no_prompt`. Inside
/// `no_prompt` on this thread it just runs (the switch is off: it fails closed).
pub(crate) fn may_prompt<R>(
    call: impl FnOnce() -> Result<R, KeychainError>,
) -> Result<R, KeychainError> {
    if INSIDE.with(std::cell::Cell::get) {
        return call();
    }
    let _held = SWITCH
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    call()
}

/// Sets the process's switch (the unit test's earlier state).
#[cfg(test)]
pub(crate) fn set_interaction_allowed_for_test(on: bool) {
    old::set_interaction_allowed(on);
}

/// While on, this thread's `set_interaction_allowed` does nothing: a switch that will not turn
/// off (the unit test of the fail-closed read-back).
#[cfg(test)]
pub(crate) fn ignore_switch_for_test(on: bool) {
    old::IGNORE_SET.with(|i| i.set(on));
}

/// Whether this thread is inside `no_prompt` now (the unit test of `PutBack`).
#[cfg(test)]
pub(crate) fn inside_now() -> bool {
    INSIDE.with(std::cell::Cell::get)
}

/// Whether the process's keychain user interaction is allowed now (the tests' check of
/// `no_prompt`).
#[doc(hidden)]
pub fn interaction_allowed_now() -> bool {
    old::interaction_allowed()
}

/// An access list that trusts no application: an item made with it cannot be read by anyone
/// without asking (the live suite's "another app's item": a quiet read of it must answer
/// `WouldPrompt` and show nothing).
pub(crate) fn trusting_no_app(label: &str) -> Result<CFRetained<SecAccess>, KeychainError> {
    old::access_trusting_no_app(&CFString::from_str(label))
}

fn c_path(path: &Path) -> Result<CString, KeychainError> {
    let text = path.to_str().ok_or(KeychainError::Unavailable)?;
    CString::new(text).map_err(|_| KeychainError::Unavailable)
}

/// Turns an out-parameter the Security framework filled into an owned reference.
fn owned<T: objc2_core_foundation::Type>(
    status: i32,
    out: *mut T,
) -> Result<CFRetained<T>, KeychainError> {
    if status != errSecSuccess {
        return Err(status_error(status));
    }
    let out = NonNull::new(out).ok_or(KeychainError::Unavailable)?;
    // SAFETY: on success the framework wrote a +1 (create/copy rule) reference to a live `T` into
    // the out-parameter, which nothing else releases: `CFRetained` takes that one reference.
    Ok(unsafe { CFRetained::from_raw(out) })
}

/// The deprecated calls, and only these (ruling 2a).
#[allow(
    deprecated,
    reason = "test-world file keychain: no non-deprecated API makes one (ADR-005)"
)]
mod old {
    use super::*;

    fn password() -> (u32, *const c_void) {
        let bytes = TEST_KEYCHAIN_PASSWORD.as_bytes();
        (
            u32::try_from(bytes.len()).unwrap_or(0),
            bytes.as_ptr().cast(),
        )
    }

    pub(super) fn create(path: &CString) -> Result<CFRetained<SecKeychain>, KeychainError> {
        let (len, pw) = password();
        let mut out: *mut SecKeychain = std::ptr::null_mut();
        let c_path = NonNull::new(path.as_ptr().cast_mut()).ok_or(KeychainError::Unavailable)?;
        // SAFETY: `c_path` is a NUL-terminated path that outlives the call; `pw` points to `len`
        // bytes of a `'static` string; no prompt is asked for; `out` is a valid out-parameter.
        let status =
            unsafe { SecKeychain::create(c_path, len, pw, false, None, NonNull::from(&mut out)) };
        owned(status, out)
    }

    pub(super) fn open(path: &CString) -> Result<CFRetained<SecKeychain>, KeychainError> {
        let mut out: *mut SecKeychain = std::ptr::null_mut();
        let c_path = NonNull::new(path.as_ptr().cast_mut()).ok_or(KeychainError::Unavailable)?;
        // SAFETY: `c_path` is a NUL-terminated path that outlives the call; `out` is a valid
        // out-parameter.
        let status = unsafe { SecKeychain::open(c_path, NonNull::from(&mut out)) };
        owned(status, out)
    }

    pub(super) fn unlock(keychain: &SecKeychain) -> Result<(), KeychainError> {
        let (len, pw) = password();
        // SAFETY: `keychain` is a live keychain reference; `pw` points to `len` bytes of a
        // `'static` string, and `use_password` says so (no dialog).
        let status = unsafe { SecKeychain::unlock(Some(keychain), len, pw, true) };
        if status == errSecSuccess {
            Ok(())
        } else {
            Err(status_error(status))
        }
    }

    pub(super) fn delete(keychain: &SecKeychain) -> Result<(), KeychainError> {
        // SAFETY: `keychain` is a live keychain reference of a file this crate made.
        let status = unsafe { SecKeychain::delete(Some(keychain)) };
        if status == errSecSuccess {
            Ok(())
        } else {
            Err(status_error(status))
        }
    }

    pub(super) fn interaction_allowed() -> bool {
        let mut state: u8 = 1;
        // SAFETY: `state` is a valid out-parameter for the call.
        let status = unsafe { SecKeychain::user_interaction_allowed(NonNull::from(&mut state)) };
        // Unknown: allowed, the framework's own default.
        status != errSecSuccess || state != 0
    }

    #[cfg(test)]
    thread_local! {
        pub(super) static IGNORE_SET: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    pub(super) fn set_interaction_allowed(on: bool) {
        #[cfg(test)]
        if IGNORE_SET.with(std::cell::Cell::get) {
            return;
        }
        // SAFETY: a process-wide switch of the Security framework, called with a plain bool.
        let _status = unsafe { SecKeychain::set_user_interaction_allowed(on) };
    }

    pub(super) fn ui_fail() -> &'static CFString {
        // SAFETY: a constant the Security framework exports; it lives as long as the process.
        unsafe { objc2_security::kSecUseAuthenticationUIFail }
    }

    pub(super) fn access_trusting_no_app(
        descriptor: &CFString,
    ) -> Result<CFRetained<SecAccess>, KeychainError> {
        let none: CFRetained<CFArray<CFType>> = CFArray::empty();
        let mut out: *mut SecAccess = std::ptr::null_mut();
        // SAFETY: `descriptor` and `none` (an empty array: no trusted application) are live CF
        // objects for the call; `out` is a valid out-parameter.
        let status = unsafe {
            SecAccess::create(descriptor, Some(none.as_opaque()), NonNull::from(&mut out))
        };
        owned(status, out)
    }
}
