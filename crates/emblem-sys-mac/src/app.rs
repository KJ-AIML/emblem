//! The application as AppKit sees it: bring an Emblem that is already running to the front, and
//! send an edit command (undo, redo) to whatever has the keyboard.
//!
//! GPUI builds the menu bar (`set_menus`). Its `OsAction` items send `cut:`, `copy:`, `paste:` and
//! `selectAll:` down the responder chain, so a page that has the keyboard gets them. Undo and redo
//! are GPUI actions there instead (`handleGPUIMenuItem:`); [`send_edit`] is how the app passes
//! them on to the page.

#![allow(unsafe_code)]

use objc2::MainThreadMarker;
use objc2::sel;
use objc2_app_kit::{NSApplication, NSApplicationActivationOptions, NSRunningApplication};
use objc2_foundation::NSString;

/// Brings to the front another running app with `bundle_id` (not this process). Returns `true`
/// when one was found and AppKit accepted the request. A process started outside an app bundle
/// (`cargo run`) has no bundle id, so it is never found and the answer is `false`.
pub fn activate_running(bundle_id: &str) -> bool {
    let me = std::process::id();
    let apps = NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(
        bundle_id,
    ));
    apps.iter()
        .filter(|app| u32::try_from(app.processIdentifier()).is_ok_and(|pid| pid != me))
        .any(|app| app.activateWithOptions(NSApplicationActivationOptions::ActivateAllWindows))
}

/// An edit command for the first responder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edit {
    Undo,
    Redo,
}

/// Sends `undo:` or `redo:` to the key window's first responder and up its responder chain (a page
/// view hands it to its undo manager). `false` off the main thread, or when nothing took it.
pub fn send_edit(edit: Edit) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let action = match edit {
        Edit::Undo => sel!(undo:),
        Edit::Redo => sel!(redo:),
    };
    let app = NSApplication::sharedApplication(mtm);
    // SAFETY: on the main thread (checked above); `undo:` and `redo:` are valid selectors of the
    // standard edit actions, which take one `sender` object argument; a nil target means the
    // first responder, and a nil sender is allowed.
    unsafe { app.sendAction_to_from(action, None, None) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_running_app_has_an_unknown_bundle_id() {
        assert!(!activate_running("app.emblem.no-such-bundle-for-tests"));
    }

    #[test]
    fn edits_off_the_main_thread_are_refused() {
        // libtest runs tests on worker threads.
        assert!(!send_edit(Edit::Undo));
    }
}
