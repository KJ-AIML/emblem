//! The import's own I/O (P4 decision 20), beside the keychain:
//!
//! - **Search's passwords:** the items Search kept in the login keychain under its label `Search`
//!   (`Vault.swift`: internet passwords, server = host, account = username, comment = last used in
//!   fractional seconds). Their attributes are listed with no prompt; each password is then read
//!   one by one, and in the real world each read shows the system's own per-item prompt (the item
//!   trusts Search, not Emblem). Explicit and owner-run only: agents and tests run it on a
//!   throwaway file keychain, with a label of their own.
//! - **The CSV file:** an open panel for one `.csv` file (`choose_csv`), the pattern of `panels`
//!   (non-blocking, the completion under `trampoline::guard`), answering the path only: the app
//!   reads at most `MAX_IMPORT_BYTES` of it off the main thread, and keeps the path for the Trash
//!   offer.

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::path::PathBuf;

use block2::RcBlock;
use emblem_primitives::Secret;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{MainThreadMarker, msg_send, sel};
use objc2_app_kit::{NSModalResponse, NSModalResponseOK, NSOpenPanel};
use objc2_foundation::{NSArray, NSString};

use crate::keychain::{Keychain, KeychainError, KeychainItem};
use crate::trampoline;

/// Search's label in its real world.
pub const SEARCH_LABEL: &str = "Search";

/// The items labelled `label` (`SEARCH_LABEL` for the real import), attributes only.
pub fn items(keychain: &Keychain, label: &str) -> Result<Vec<KeychainItem>, KeychainError> {
    keychain.list_foreign(label)
}

/// The password of one of those items. `quiet`: never a prompt (`WouldPrompt` instead); a test
/// world reads quietly, the real world with the system's prompt.
pub fn secret(
    keychain: &Keychain,
    label: &str,
    item: &KeychainItem,
    quiet: bool,
) -> Result<Secret, KeychainError> {
    keychain.read_labelled(label, &item.site, &item.user, quiet)
}

/// Shows an open panel for one CSV file, saying `message`; `done` gets the chosen path, or `None`
/// when the panel is cancelled (or off the main thread, at once). Nothing is read here.
pub fn choose_csv(message: &str, done: impl FnOnce(Option<PathBuf>) + 'static) {
    let Some(mtm) = MainThreadMarker::new() else {
        done(None);
        return;
    };
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setCanChooseFiles(true);
    panel.setCanChooseDirectories(false);
    panel.setAllowsMultipleSelection(false);
    panel.setMessage(Some(&NSString::from_str(message)));
    panel.setPrompt(Some(&NSString::from_str("Import")));
    if let Some(csv) = csv_type() {
        let types = NSArray::from_retained_slice(&[csv]);
        // SAFETY: `setAllowedContentTypes:` takes an `NSArray` of `UTType`, which `types` is (made
        // by `UTType` itself); main thread.
        unsafe {
            let () = msg_send![&panel, setAllowedContentTypes: &*types];
        }
    }
    let shown: Retained<NSOpenPanel> = panel.clone();
    let done = RefCell::new(Some(done));
    let handler = RcBlock::new(move |response: NSModalResponse| {
        trampoline::guard(|| {
            let Some(done) = done.borrow_mut().take() else {
                return;
            };
            if response != NSModalResponseOK {
                done(None);
                return;
            }
            let chosen = shown
                .URL()
                .and_then(|url| url.path())
                .map(|p| PathBuf::from(p.to_string()));
            done(chosen);
        });
    });
    panel.beginWithCompletionHandler(&handler);
}

/// `+[UTType typeWithFilenameExtension:@"csv"]`, when the class is there and knows it.
fn csv_type() -> Option<Retained<AnyObject>> {
    let class = AnyClass::get(c"UTType")?;
    if !class.responds_to(sel!(typeWithFilenameExtension:)) {
        return None;
    }
    let ext = NSString::from_str("csv");
    // SAFETY: the class answers the selector (checked above); it takes an `NSString` and returns a
    // `UTType` or nil (autoreleased: `Retained` retains it); main thread.
    unsafe { msg_send![class, typeWithFilenameExtension: &*ext] }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    #[test]
    fn no_panel_off_the_main_thread() {
        let said = Rc::new(Cell::new(false));
        let into = Rc::clone(&said);
        choose_csv("Choose", move |path| into.set(path.is_none()));
        assert!(said.get());
        assert_eq!(SEARCH_LABEL, "Search");
    }
}
