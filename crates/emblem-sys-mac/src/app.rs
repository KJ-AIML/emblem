//! The application as AppKit sees it: bring an Emblem that is already running (by pid) to the
//! front, and send an edit command (undo, redo) to whatever has the keyboard.
//!
//! GPUI builds the menu bar (`set_menus`). Its `OsAction` items send `cut:`, `copy:`, `paste:` and
//! `selectAll:` down the responder chain, so a page that has the keyboard gets them. Undo and redo
//! are GPUI actions there instead (`handleGPUIMenuItem:`); [`send_edit`] is how the app passes
//! them on to the page.

#![allow(unsafe_code)]

use objc2::MainThreadMarker;
use objc2::sel;
use objc2_app_kit::{NSApplication, NSApplicationActivationOptions, NSRunningApplication};

/// Brings the running app with process id `pid` to the front. `false` when `pid` is this
/// process, is no running application (it has quit, or is not a GUI app), or AppKit refused. A
/// process started from a shell (`cargo run`) is still a running application with a pid, so this
/// works without an app bundle; the caller finds the pid in the profile's pid file.
pub fn activate_pid(pid: i32) -> bool {
    if u32::try_from(pid).map_or(true, |p| p == std::process::id() || p == 0) {
        return false;
    }
    NSRunningApplication::runningApplicationWithProcessIdentifier(pid).is_some_and(|app| {
        app.activateWithOptions(NSApplicationActivationOptions::ActivateAllWindows)
    })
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
    fn no_app_to_activate_for_a_bad_pid() {
        // Not a process, our own process, and the kernel's.
        assert!(!activate_pid(-1));
        assert!(!activate_pid(0));
        assert!(!activate_pid(i32::try_from(std::process::id()).unwrap()));
        // A process that has exited.
        let mut child = std::process::Command::new("/usr/bin/true").spawn().unwrap();
        let pid = i32::try_from(child.id()).unwrap();
        child.wait().unwrap();
        assert!(!activate_pid(pid));
    }

    #[test]
    fn edits_off_the_main_thread_are_refused() {
        // libtest runs tests on worker threads.
        assert!(!send_edit(Edit::Undo));
    }
}
