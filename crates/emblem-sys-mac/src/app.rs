//! The application as AppKit sees it: bring an Emblem that is already running (by pid) to the
//! front, send an edit command (undo, redo) to whatever has the keyboard, hand a link for
//! another app to macOS (`open_external`), and name the app that would take it (`app_name_for`,
//! for "Open <app> to handle this link?").
//!
//! GPUI builds the menu bar (`set_menus`). Its `OsAction` items send `cut:`, `copy:`, `paste:` and
//! `selectAll:` down the responder chain, so a page that has the keyboard gets them. Undo and redo
//! are GPUI actions there instead (`handleGPUIMenuItem:`); [`send_edit`] is how the app passes
//! them on to the page.

#![allow(unsafe_code)]

use emblem_domain::ExternalUrl;
use objc2::MainThreadMarker;
use objc2::sel;
use objc2_app_kit::{
    NSApplication, NSApplicationActivationOptions, NSRunningApplication, NSWorkspace,
};
use objc2_foundation::{NSFileManager, NSString, NSURL};

/// The bundle identifier of Emblem's app bundle.
pub const BUNDLE_ID: &str = "app.emblem.Emblem";

/// The bundle identifier of the bench's bundle (`cargo xtask bench`, `target/bench/Emblem.app`):
/// its own, so it shares no caches or WebKit data with a real install (AGENTS.md R9).
pub const BENCH_BUNDLE_ID: &str = "app.emblem.Emblem.bench";

/// The file name of Emblem's executable, which an unbundled run (`cargo run`) has.
pub const EXECUTABLE_NAME: &str = "emblem";

/// Brings the running app with process id `pid` to the front. `false` when `pid` is this
/// process, is no running application (it has quit, or is not a GUI app), is not an Emblem
/// (`is_emblem`: a stale pid file can name a pid the system has given to another app), or AppKit
/// refused. A process started from a shell (`cargo run`) is still a running application with a
/// pid, so this works without an app bundle; the caller finds the pid in the profile's pid file.
pub fn activate_pid(pid: i32) -> bool {
    if u32::try_from(pid).map_or(true, |p| p == std::process::id() || p == 0) {
        return false;
    }
    NSRunningApplication::runningApplicationWithProcessIdentifier(pid).is_some_and(|app| {
        let bundle = app.bundleIdentifier().map(|id| id.to_string());
        let exe = app
            .executableURL()
            .and_then(|url| url.lastPathComponent())
            .map(|name| name.to_string());
        is_emblem(bundle.as_deref(), exe.as_deref())
            && app.activateWithOptions(NSApplicationActivationOptions::ActivateAllWindows)
    })
}

/// Is a running application with this bundle identifier and executable file name an Emblem? A
/// bundled app must be ours (`BUNDLE_ID`, or the bench's `BENCH_BUNDLE_ID`); one with no bundle
/// identifier (an unbundled run) must run an executable named `emblem`.
pub fn is_emblem(bundle_id: Option<&str>, executable_name: Option<&str>) -> bool {
    match bundle_id {
        Some(id) => id == BUNDLE_ID || id == BENCH_BUNDLE_ID,
        None => executable_name == Some(EXECUTABLE_NAME),
    }
}

/// Opens `url` in the app macOS has for its scheme (`NSWorkspace openURL:`: Mail for `mailto:`,
/// FaceTime for `tel:`). An `ExternalUrl` is never a web scheme or a file (`emblem-domain`
/// `popups`), so this can only hand a link to another app, never open a file or a web page.
/// Only `mailto:` and `tel:`, or another scheme the person said **Open** to (`confirmed`, from
/// `Effect::OpenExternal`: the app passes it only after "Open <app> to handle this link?";
/// `may_open_external`); anything else is refused here too, whatever the engine asked. `false`
/// for that, off the main thread, for a URL Foundation cannot read, or when no app took it.
/// Synchronous: no callback.
pub fn open_external(url: &ExternalUrl, confirmed: bool) -> bool {
    if !may_open_external(url, confirmed) || MainThreadMarker::new().is_none() {
        return false;
    }
    let Some(ns_url) = NSURL::URLWithString(&NSString::from_str(url.as_str())) else {
        return false;
    };
    NSWorkspace::sharedWorkspace().openURL(&ns_url)
}

/// May `open_external` open `url`? `mailto:` and `tel:` (`opens_without_asking`); every other
/// app's scheme only with the person's yes (`confirmed`).
pub fn may_open_external(url: &ExternalUrl, confirmed: bool) -> bool {
    confirmed || url.opens_without_asking()
}

/// The name of the app macOS would open `url` with ("zoom.us" for `zoommtg:`), for "Open <app>
/// to handle this link?". `None` off the main thread, for a URL Foundation cannot read, or when
/// no app takes its scheme (the window names the scheme then). It opens nothing.
pub fn app_name_for(url: &ExternalUrl) -> Option<String> {
    MainThreadMarker::new()?;
    let ns_url = NSURL::URLWithString(&NSString::from_str(url.as_str()))?;
    let app = NSWorkspace::sharedWorkspace().URLForApplicationToOpenURL(&ns_url)?;
    let path = app.path()?;
    let name = NSFileManager::defaultManager()
        .displayNameAtPath(&path)
        .to_string();
    let name = name.strip_suffix(".app").unwrap_or(&name).trim().to_owned();
    (!name.is_empty()).then_some(name)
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
    fn only_mailto_and_tel_may_open_unless_confirmed() {
        for ok in ["mailto:a@b.test", "tel:+15551234"] {
            let url = ExternalUrl::parse(ok).unwrap();
            assert!(may_open_external(&url, false), "{ok}");
            assert!(may_open_external(&url, true), "{ok}");
        }
        for asks in [
            "zoommtg://zoom.us/join",
            "x-apple.systempreferences:",
            "ssh://h",
        ] {
            let url = ExternalUrl::parse(asks).unwrap();
            assert!(!may_open_external(&url, false), "{asks}");
            assert!(!open_external(&url, false), "{asks}");
            // The person said Open.
            assert!(may_open_external(&url, true), "{asks}");
        }
    }

    #[test]
    fn app_names_are_main_thread_only() {
        // libtest runs this on a worker thread: no answer, and nothing opens.
        let url = ExternalUrl::parse("mailto:nobody@example.invalid").unwrap();
        assert_eq!(app_name_for(&url), None);
    }

    #[test]
    fn open_external_is_main_thread_only() {
        // libtest runs this on a worker thread: refused, and no Mail opens.
        let url = ExternalUrl::parse("mailto:nobody@example.invalid").unwrap();
        assert!(!open_external(&url, false));
    }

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
    fn only_an_emblem_is_brought_to_the_front() {
        assert!(is_emblem(Some("app.emblem.Emblem"), Some("emblem")));
        assert!(is_emblem(Some("app.emblem.Emblem"), Some("Emblem")));
        // Another app, whatever its executable is called.
        assert!(!is_emblem(Some("com.apple.Safari"), Some("emblem")));
        assert!(!is_emblem(Some(""), Some("emblem")));
        // Task 17: the bench's bundle has its own id, and is an Emblem too; a longer one is not.
        assert!(is_emblem(Some("app.emblem.Emblem.bench"), Some("emblem")));
        assert!(!is_emblem(Some("app.emblem.Emblem.benchx"), Some("emblem")));
        assert!(!is_emblem(Some("app.emblem.Emblem.other"), Some("emblem")));
        // An unbundled run: the executable's name decides.
        assert!(is_emblem(None, Some("emblem")));
        assert!(!is_emblem(None, Some("emblem-bench")));
        assert!(!is_emblem(None, Some("Emblem")));
        assert!(!is_emblem(None, None));
    }

    #[test]
    fn edits_off_the_main_thread_are_refused() {
        // libtest runs tests on worker threads.
        assert!(!send_edit(Edit::Undo));
    }
}
