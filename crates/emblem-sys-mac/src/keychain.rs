//! The keychain of the vault (P4, ADR-005, decisions 1 to 3): one `kSecClassInternetPassword` item
//! per saved sign-in (server = host, port when not the default, protocol HTTP or HTTPS,
//! authentication type HTML form, account = username, label `Emblem`, comment = last used in Unix
//! seconds). Every query carries the label; a list asks for attributes only, and one secret is read
//! per call.
//!
//! - **The real world** uses the login keychain (`Location::Login`): no search list is given, so
//!   the user's own list is searched, and the label keeps Emblem to its own items.
//! - **A file keychain** (`Location::File`, the live suite) is searched only through
//!   `kSecMatchSearchList`, and written only through `kSecUseKeychain`: never the user's list.
//!
//! Errors carry an `OSStatus` at most, never a site, a username or a password; nothing here logs.
//! A call may block (a real-world read can show the system's prompt): the app calls these off its
//! main thread.

#![allow(unsafe_code)]

use std::path::PathBuf;
use std::ptr::NonNull;
use std::sync::Mutex;

use emblem_domain::vault::Site;
use emblem_primitives::{Secret, Username};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFData, CFDictionary, CFMutableDictionary, CFNumber, CFRetained, CFString,
    CFType,
};
use objc2_security::{
    SecItemAdd, SecItemCopyMatching, SecItemDelete, SecItemUpdate, errSecAuthFailed,
    errSecInteractionNotAllowed, errSecItemNotFound, errSecSuccess, errSecUserCanceled,
};

use crate::keychain_file::{self, FileKeychain};

/// Emblem's label in the real world.
pub const LABEL: &str = "Emblem";

/// Which keychain, and the label its items carry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Location {
    /// The person's login keychain (the real world only).
    Login { label: String },
    /// A file keychain at `path` (the live suite's throwaway keychain).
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

/// Whether a read must never show a prompt: a quiet one, and every read of a file keychain (a
/// test keychain never asks anyone).
pub fn no_ui(quiet: bool, file: bool) -> bool {
    quiet || file
}

/// The error of a failed `OSStatus` (decision 1's table): not found, the person said no, a prompt
/// that a quiet call refused, or the number.
pub fn status_error(status: i32) -> KeychainError {
    match status {
        s if s == errSecItemNotFound => KeychainError::NotFound,
        s if s == errSecAuthFailed || s == errSecUserCanceled => KeychainError::Denied,
        s if s == errSecInteractionNotAllowed => KeychainError::WouldPrompt,
        s => KeychainError::Os(s),
    }
}

fn checked(status: i32) -> Result<(), KeychainError> {
    if status == errSecSuccess {
        Ok(())
    } else {
        Err(status_error(status))
    }
}

/// One item's attributes, never its password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeychainItem {
    pub site: Site,
    pub user: Username,
    pub last_used_s: Option<u64>,
}

/// An open keychain: the label its items carry, and the file keychain when it is one.
pub struct Keychain {
    label: String,
    file: Option<Mutex<FileKeychain>>,
}

impl std::fmt::Debug for Keychain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Keychain")
            .field("file", &self.file.is_some())
            .finish_non_exhaustive()
    }
}

type Query = CFRetained<CFMutableDictionary<CFString, CFType>>;

/// One listed item's attributes.
type Row = CFDictionary<CFString, CFType>;

/// What a query is for: the file keychain is named differently in a search and in an add.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Use {
    Search,
    Add,
}

/// Whose item a query names. Emblem's own items carry, beside the label, the authentication type
/// HTML form and the security domain = the label: the keychain tells internet passwords apart by
/// (server, protocol, port, account, authentication type, security domain, path), NOT by label,
/// so without the domain an item another app keeps for the same site and account in the same
/// shape (Search's own, measured in the live suite) would make Emblem's add a duplicate. Another
/// app's item (the Search import) is named by its label and its site and account only.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Whose {
    Own,
    Foreign,
}

/// The live suite's stand-ins for items Emblem did not make (`Keychain::add_for_test`).
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestItem {
    /// Another app's item: the handle's label, no security domain, the authentication type HTML
    /// form (Search's shape) or the default one (git's token).
    AnotherApp { html_form: bool },
    /// An item whose access list trusts no application: reading it always asks.
    TrustsNoApp,
}

impl Keychain {
    /// Opens the keychain at `location`: the login keychain is always there; a file keychain is
    /// made (with its folder) when there is none, and unlocked with the throwaway password.
    pub fn open(location: Location) -> Result<Keychain, KeychainError> {
        match location {
            Location::Login { label } => Ok(Keychain { label, file: None }),
            Location::File { path, label } => {
                let file = keychain_file::open_or_create(&path)?;
                Ok(Keychain {
                    label,
                    file: Some(Mutex::new(file)),
                })
            }
        }
    }

    /// Every item with the label: attributes only, no prompt.
    pub fn list(&self) -> Result<Vec<KeychainItem>, KeychainError> {
        self.list_labelled(&self.label)
    }

    /// One item's password. `quiet`: never a prompt (`kSecUseAuthenticationUIFail`): `WouldPrompt`
    /// instead.
    pub fn read(&self, site: &Site, user: &Username, quiet: bool) -> Result<Secret, KeychainError> {
        self.read_as(&self.label, Whose::Own, site, user, quiet)
    }

    /// Updates the item for (`site`, `user`), or adds it. The comment is set only for `Some`.
    pub fn save(
        &self,
        site: &Site,
        user: &Username,
        secret: &Secret,
        last_used_s: Option<u64>,
    ) -> Result<(), KeychainError> {
        self.with_file(|file| {
            let data = CFData::from_bytes(secret.expose().as_bytes());
            let comment = last_used_s.map(|s| CFString::from_str(&s.to_string()));
            let fields = new_query();
            set(&fields, k_sec_value_data(), &data);
            if let Some(comment) = &comment {
                set(&fields, k_sec_attr_comment(), comment);
            }
            let query = self.identity(&self.label, Whose::Own, site, user, Use::Search, file);
            // SAFETY: both dictionaries are live CF dictionaries of CF keys and values.
            let status = unsafe { SecItemUpdate(as_dict(&query), as_dict(&fields)) };
            if status != errSecItemNotFound {
                return checked(status);
            }
            let add = self.identity(&self.label, Whose::Own, site, user, Use::Add, file);
            set(&add, k_sec_value_data(), &data);
            if let Some(comment) = &comment {
                set(&add, k_sec_attr_comment(), comment);
            }
            // SAFETY: `add` is a live CF dictionary; no result is asked for (null out-parameter).
            checked(unsafe { SecItemAdd(as_dict(&add), std::ptr::null_mut()) })
        })
    }

    /// Sets the item's last-used time.
    pub fn touch(&self, site: &Site, user: &Username, at_s: u64) -> Result<(), KeychainError> {
        self.with_file(|file| {
            let query = self.identity(&self.label, Whose::Own, site, user, Use::Search, file);
            let changes = new_query();
            set(
                &changes,
                k_sec_attr_comment(),
                &CFString::from_str(&at_s.to_string()),
            );
            // SAFETY: both dictionaries are live CF dictionaries of CF keys and values.
            checked(unsafe { SecItemUpdate(as_dict(&query), as_dict(&changes)) })
        })
    }

    /// Deletes the item for (`site`, `user`) with the label, and nothing else.
    pub fn delete(&self, site: &Site, user: &Username) -> Result<(), KeychainError> {
        self.with_file(|file| {
            let query = self.identity(&self.label, Whose::Own, site, user, Use::Search, file);
            // SAFETY: `query` is a live CF dictionary of CF keys and values.
            checked(unsafe { SecItemDelete(as_dict(&query)) })
        })
    }

    /// The items another app labelled `label` (Search's import: `Search`), attributes only.
    pub fn list_foreign(&self, label: &str) -> Result<Vec<KeychainItem>, KeychainError> {
        self.list_labelled(label)
    }

    /// The password of another app's item labelled `label` for (`site`, `user`) (the Search
    /// import, `search_import`).
    pub fn read_labelled(
        &self,
        label: &str,
        site: &Site,
        user: &Username,
        quiet: bool,
    ) -> Result<Secret, KeychainError> {
        self.read_as(label, Whose::Foreign, site, user, quiet)
    }

    /// One read. A quiet one, and every read of a file keychain, asks the framework for no prompt
    /// twice over: the query's `kSecUseAuthenticationUIFail` (`read_query`), and the process's
    /// user-interaction switch turned off for the call (`keychain_file::no_prompt`, which every call
    /// on a file keychain goes through anyway), which is what the legacy keychain's access-list
    /// prompt honours (measured: with the flag alone a quiet read of an item that trusts no app
    /// showed the prompt).
    fn read_as(
        &self,
        label: &str,
        whose: Whose,
        site: &Site,
        user: &Username,
        quiet: bool,
    ) -> Result<Secret, KeychainError> {
        let no_ui = no_ui(quiet, self.file.is_some());
        self.with_file(|file| {
            let query = self.read_query(label, whose, site, user, no_ui, file);
            // A file keychain's call is inside `no_prompt` already (`with_file`): the login
            // keychain's quiet read goes through it here (never twice: its lock is not reentrant).
            let found = if no_ui && file.is_none() {
                keychain_file::no_prompt(|| copy_matching(&query))
            } else {
                copy_matching(&query)
            }
            .map_err(|e| {
                // With the prompt refused up front, the legacy keychain says "denied" (measured):
                // nobody was asked, so it is the prompt that was refused.
                if no_ui && e == KeychainError::Denied {
                    KeychainError::WouldPrompt
                } else {
                    e
                }
            })?;
            let data = found
                .downcast::<CFData>()
                .map_err(|_| KeychainError::Unavailable)?;
            let text = String::from_utf8(data.to_vec()).map_err(|_| KeychainError::Unavailable)?;
            Ok(Secret::new(text))
        })
    }

    /// The live suite's items that Emblem would not make (`TestItem`), under this handle's label.
    /// A file keychain only: the login keychain answers `Unavailable`.
    #[doc(hidden)]
    pub fn add_for_test(
        &self,
        kind: TestItem,
        site: &Site,
        user: &Username,
        secret: &Secret,
    ) -> Result<(), KeychainError> {
        if self.file.is_none() {
            return Err(KeychainError::Unavailable);
        }
        self.with_file(|file| {
            let (whose, auth_type, access) = match kind {
                TestItem::AnotherApp { html_form } => (
                    Whose::Foreign,
                    if html_form {
                        k_sec_attr_authentication_type_html_form()
                    } else {
                        k_sec_attr_authentication_type_default()
                    },
                    None,
                ),
                TestItem::TrustsNoApp => (
                    Whose::Own,
                    k_sec_attr_authentication_type_html_form(),
                    Some(keychain_file::trusting_no_app(&self.label)?),
                ),
            };
            let add = self.identity(&self.label, whose, site, user, Use::Add, file);
            set(
                &add,
                k_sec_value_data(),
                &CFData::from_bytes(secret.expose().as_bytes()),
            );
            set(&add, k_sec_attr_authentication_type(), auth_type);
            if let Some(access) = &access {
                set(&add, k_sec_attr_access(), &**access);
            }
            // SAFETY: `add` is a live CF dictionary; no result is asked for (null out-parameter).
            checked(unsafe { SecItemAdd(as_dict(&add), std::ptr::null_mut()) })
        })
    }

    fn list_labelled(&self, label: &str) -> Result<Vec<KeychainItem>, KeychainError> {
        self.with_file(|file| {
            let query = self.base(label, Use::Search, file);
            set(&query, k_sec_return_attributes(), CFBoolean::new(true));
            set(&query, k_sec_match_limit(), k_sec_match_limit_all());
            let found = match copy_matching(&query) {
                Ok(found) => found,
                Err(KeychainError::NotFound) => return Ok(Vec::new()),
                Err(e) => return Err(e),
            };
            let rows = found
                .downcast::<CFArray>()
                .map_err(|_| KeychainError::Unavailable)?;
            // SAFETY: a list of attributes is an array of CF dictionaries (CF objects).
            let rows: CFRetained<CFArray<CFType>> = unsafe { CFRetained::cast_unchecked(rows) };
            let mut items = Vec::new();
            for row in rows.to_vec() {
                let Ok(row) = row.downcast::<CFDictionary>() else {
                    continue;
                };
                // SAFETY: a keychain attribute dictionary's keys are CFStrings and its values CF
                // objects.
                let row: CFRetained<Row> = unsafe { CFRetained::cast_unchecked(row) };
                if let Some(item) = item_of(&row) {
                    items.push(item);
                }
            }
            Ok(items)
        })
    }

    /// Runs `f` with the file keychain held (calls on one file keychain go one at a time), and,
    /// for a file keychain, with the keychain's user interaction off for the whole call
    /// (`keychain_file::no_prompt`): a test keychain never shows a dialog, whatever the call.
    fn with_file<R>(
        &self,
        f: impl FnOnce(Option<&FileKeychain>) -> Result<R, KeychainError>,
    ) -> Result<R, KeychainError> {
        match &self.file {
            None => f(None),
            Some(file) => {
                let held = file
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                keychain_file::no_prompt(|| f(Some(&held)))
            }
        }
    }

    /// The query of one read: the item's name, its data, one match, and no prompt when `no_ui`.
    fn read_query(
        &self,
        label: &str,
        whose: Whose,
        site: &Site,
        user: &Username,
        no_ui: bool,
        file: Option<&FileKeychain>,
    ) -> Query {
        let query = self.identity(label, whose, site, user, Use::Search, file);
        set(&query, k_sec_return_data(), CFBoolean::new(true));
        set(&query, k_sec_match_limit(), k_sec_match_limit_one());
        if no_ui {
            set(
                &query,
                k_sec_use_authentication_ui(),
                keychain_file::ui_fail(),
            );
        }
        query
    }

    /// The class and the label, and the file keychain as the one to search (or to add to).
    fn base(&self, label: &str, used: Use, file: Option<&FileKeychain>) -> Query {
        let query = new_query();
        set(&query, k_sec_class(), k_sec_class_internet_password());
        set(&query, k_sec_attr_label(), &CFString::from_str(label));
        if let Some(file) = file {
            match used {
                Use::Search => {
                    let list = CFArray::from_objects(&[&*file.0]);
                    set(&query, k_sec_match_search_list(), &list);
                }
                Use::Add => set(&query, k_sec_use_keychain(), &*file.0),
            }
        }
        query
    }

    /// `base` plus the item's name: server, protocol, port (0 for the default), account;
    /// for Emblem's own, the authentication type and the security domain too (`Whose`).
    fn identity(
        &self,
        label: &str,
        whose: Whose,
        site: &Site,
        user: &Username,
        used: Use,
        file: Option<&FileKeychain>,
    ) -> Query {
        let query = self.base(label, used, file);
        set(
            &query,
            k_sec_attr_server(),
            &CFString::from_str(site.host()),
        );
        let protocol = if site.is_clear() {
            k_sec_attr_protocol_http()
        } else {
            k_sec_attr_protocol_https()
        };
        set(&query, k_sec_attr_protocol(), protocol);
        // Always named, 0 for the default: a query without a port matches every port (measured:
        // a read for `https://a` answered the item of `https://a:8443`).
        let port = site.port().map_or(0, i32::from);
        set(&query, k_sec_attr_port(), &CFNumber::new_i32(port));
        set(
            &query,
            k_sec_attr_account(),
            &CFString::from_str(user.as_str()),
        );
        if whose == Whose::Own {
            set(
                &query,
                k_sec_attr_authentication_type(),
                k_sec_attr_authentication_type_html_form(),
            );
            set(
                &query,
                k_sec_attr_security_domain(),
                &CFString::from_str(label),
            );
        }
        query
    }
}

fn new_query() -> Query {
    CFMutableDictionary::<CFString, CFType>::empty()
}

fn set(query: &Query, key: &CFString, value: &impl AsRef<CFType>) {
    query.set(key, value.as_ref());
}

fn as_dict(query: &Query) -> &CFDictionary {
    let typed: &CFDictionary<CFString, CFType> = query;
    typed.as_ref()
}

/// `SecItemCopyMatching`'s one result, owned.
fn copy_matching(query: &Query) -> Result<CFRetained<CFType>, KeychainError> {
    let mut out: *const CFType = std::ptr::null();
    // SAFETY: `query` is a live CF dictionary; `out` is a valid out-parameter.
    let status = unsafe { SecItemCopyMatching(as_dict(query), &mut out) };
    checked(status)?;
    let out = NonNull::new(out.cast_mut()).ok_or(KeychainError::NotFound)?;
    // SAFETY: on success the framework wrote a +1 (copy rule) reference into `out`, which
    // nothing else releases: `CFRetained` takes that one reference.
    Ok(unsafe { CFRetained::from_raw(out) })
}

/// One listed item's attributes as a `KeychainItem`; `None` for an item that is no website's
/// (no server, another protocol, a host `Site` does not take). An item with no account is the
/// empty username (Search's lesson: a password-only sign-in).
fn item_of(row: &Row) -> Option<KeychainItem> {
    let server = string_of(row, k_sec_attr_server())?;
    let protocol = string_of(row, k_sec_attr_protocol());
    let scheme = match protocol.as_deref() {
        Some(p) if p == k_sec_attr_protocol_http().to_string() => "http",
        Some(p) if p == k_sec_attr_protocol_https().to_string() => "https",
        // An item saved with no protocol (by hand, or another tool): the safe reading.
        None => "https",
        Some(_) => return None,
    };
    let port = number_of(row, k_sec_attr_port()).filter(|p| *p > 0);
    let text = match port {
        Some(port) => format!("{scheme}://{server}:{port}"),
        None => format!("{scheme}://{server}"),
    };
    let site = Site::parse(&text)?;
    let user = Username::new(&string_of(row, k_sec_attr_account()).unwrap_or_default())?;
    let last_used_s = string_of(row, k_sec_attr_comment()).and_then(|c| seconds_of(&c));
    Some(KeychainItem {
        site,
        user,
        last_used_s,
    })
}

/// The last-used time a comment holds: Unix seconds, or Search's fractional seconds
/// (`1700000000.25`), read to the whole second.
pub fn seconds_of(comment: &str) -> Option<u64> {
    let whole = comment.trim().split('.').next()?;
    whole.parse().ok()
}

fn string_of(row: &Row, key: &CFString) -> Option<String> {
    let value = row.get(key)?;
    value.downcast_ref::<CFString>().map(ToString::to_string)
}

fn number_of(row: &Row, key: &CFString) -> Option<i64> {
    let value = row.get(key)?;
    value.downcast_ref::<CFNumber>().and_then(CFNumber::as_i64)
}

// The framework's constants, each in one place (snake case: `k_sec_attr_server` is `kSecAttrServer`).
macro_rules! constants {
    ($($fn_name:ident = $name:ident),* $(,)?) => {$(
        fn $fn_name() -> &'static CFString {
            // SAFETY: a constant the Security framework exports; it lives as long as the process.
            unsafe { objc2_security::$name }
        }
    )*};
}

constants!(
    k_sec_class = kSecClass,
    k_sec_class_internet_password = kSecClassInternetPassword,
    k_sec_attr_server = kSecAttrServer,
    k_sec_attr_port = kSecAttrPort,
    k_sec_attr_protocol = kSecAttrProtocol,
    k_sec_attr_protocol_http = kSecAttrProtocolHTTP,
    k_sec_attr_protocol_https = kSecAttrProtocolHTTPS,
    k_sec_attr_authentication_type = kSecAttrAuthenticationType,
    k_sec_attr_authentication_type_html_form = kSecAttrAuthenticationTypeHTMLForm,
    k_sec_attr_authentication_type_default = kSecAttrAuthenticationTypeDefault,
    k_sec_attr_security_domain = kSecAttrSecurityDomain,
    k_sec_attr_account = kSecAttrAccount,
    k_sec_attr_label = kSecAttrLabel,
    k_sec_attr_comment = kSecAttrComment,
    k_sec_attr_access = kSecAttrAccess,
    k_sec_return_attributes = kSecReturnAttributes,
    k_sec_return_data = kSecReturnData,
    k_sec_match_limit = kSecMatchLimit,
    k_sec_match_limit_all = kSecMatchLimitAll,
    k_sec_match_limit_one = kSecMatchLimitOne,
    k_sec_match_search_list = kSecMatchSearchList,
    k_sec_use_keychain = kSecUseKeychain,
    k_sec_use_authentication_ui = kSecUseAuthenticationUI,
    k_sec_value_data = kSecValueData,
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_map_as_decision_1_says() {
        assert_eq!(status_error(-25300), KeychainError::NotFound);
        assert_eq!(status_error(-25293), KeychainError::Denied);
        assert_eq!(status_error(-128), KeychainError::Denied);
        assert_eq!(status_error(-25308), KeychainError::WouldPrompt);
        assert_eq!(status_error(-25299), KeychainError::Os(-25299));
        assert_eq!(
            KeychainError::Os(-25300).to_string(),
            "keychain error -25300"
        );
        assert!(checked(0).is_ok());
    }

    #[test]
    fn a_quiet_read_and_every_file_read_ask_for_no_ui() {
        assert!(no_ui(true, false));
        assert!(no_ui(false, true));
        assert!(no_ui(true, true));
        assert!(
            !no_ui(false, false),
            "only the real world's own read may show the prompt"
        );
        let k = Keychain::open(Location::Login {
            label: LABEL.to_owned(),
        })
        .unwrap();
        let site = Site::parse("https://t4a.example").unwrap();
        let user = Username::new("t4-user").unwrap();
        let fail = keychain_file::ui_fail();
        let quiet = k.read_query(LABEL, Whose::Own, &site, &user, true, None);
        assert_eq!(
            quiet
                .get(k_sec_use_authentication_ui())
                .and_then(|v| v.downcast::<CFString>().ok())
                .map(|v| v.to_string()),
            Some(fail.to_string()),
            "a no-UI read carries kSecUseAuthenticationUIFail"
        );
        let asking = k.read_query(LABEL, Whose::Own, &site, &user, false, None);
        assert!(asking.get(k_sec_use_authentication_ui()).is_none());
    }

    #[test]
    fn the_no_prompt_switch_is_off_inside_and_back_after() {
        // No keychain is touched: only the process's switch, read back.
        let seen = keychain_file::no_prompt(|| Ok(keychain_file::interaction_allowed_now()));
        assert_eq!(seen, Ok(false), "interaction is off inside");
        let nested = keychain_file::no_prompt(|| {
            keychain_file::no_prompt(|| Ok(keychain_file::interaction_allowed_now()))
        });
        assert_eq!(
            nested,
            Ok(false),
            "a call inside a call runs, still off (no deadlock)"
        );
        assert!(
            keychain_file::interaction_allowed_now(),
            "and back on after"
        );
    }

    #[test]
    fn a_comment_is_read_as_whole_seconds() {
        assert_eq!(seconds_of("1700000000"), Some(1_700_000_000));
        assert_eq!(seconds_of("1700000000.75"), Some(1_700_000_000));
        assert_eq!(seconds_of(" 12 "), Some(12));
        assert_eq!(seconds_of("soon"), None);
        assert_eq!(seconds_of(""), None);
    }

    #[test]
    fn the_debug_of_a_keychain_names_nothing() {
        let k = Keychain::open(Location::Login {
            label: LABEL.to_owned(),
        })
        .unwrap();
        assert_eq!(format!("{k:?}"), "Keychain { file: false, .. }");
    }
}
