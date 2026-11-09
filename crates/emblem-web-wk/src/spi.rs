//! Every WebKit SPI (private API) this crate touches, in one place. Each one is asked for with
//! `respondsToSelector:` first, so a WebKit without it degrades instead of crashing.
//!
//! - `-[WKWebView _webProcessIdentifier]`: the pid of the page's content process, which
//!   `Effect::KillContentForTest` (test worlds only) kills with `SIGKILL`, a real crash.
//!   `[decided-by-agent]` not `_killWebContentProcess`: on this WebKit (macOS 27) that SPI ends
//!   the process as "requested by the client", WebKit then calls no
//!   `webViewWebContentProcessDidTerminate:`, and a `reload` of the view never loads (measured:
//!   no `ContentCrashed`, no `LoadFinished` in 5 s). Without the pid SPI `caps.kill_for_test` is
//!   false. A content process WebKit shares between views (a page and the window it opened) takes
//!   those views down too: fine for a test hook, which is all this is.
//! - `+[_WKUserStyleSheet initWithSource:forMainFrameOnly:]` and `-[WKUserContentController
//!   _addUserStyleSheet:]`: a user style sheet. WebKit's public API has user scripts but no user
//!   style sheet (`WKUserStyleSheet` is not there; only the SPI is), and find on page needs one: the
//!   colours of its highlights (`::highlight(emblem-find)`) must not be a `<style>` in the page's
//!   own DOM. Without it find still counts, scrolls and answers; the matches are not coloured
//!   (`find`).
//! - `-[WKNavigationDelegate _webView:navigation:didSameDocumentNavigation:]`: not a call but a
//!   private delegate method WebKit calls when it has one (`delegates.rs`). A same-document
//!   navigation (a fragment, `pushState`) gets no `didFinishNavigation:`, so this is how a
//!   `Navigate` to `#frag` that the engine started still ends in `LoadFinished`. Without it such
//!   a load ends only through `tab.wait`'s timeout.

#![allow(unsafe_code)]

use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject, NSObjectProtocol};
use objc2::{ClassType, msg_send, sel};
use objc2_foundation::NSString;
use objc2_web_kit::{WKUserContentController, WKWebView};

/// The content-process pid SPI's selector name.
pub const CONTENT_PID: &str = "_webProcessIdentifier";

/// The private same-document delegate method's selector name.
pub const SAME_DOCUMENT: &str = "_webView:navigation:didSameDocumentNavigation:";

/// Does this WebKit's `WKWebView` tell its content process's pid?
pub(crate) fn can_kill_content() -> bool {
    WKWebView::class().responds_to(sel!(_webProcessIdentifier))
}

/// The pid of `web`'s content process, if it has one now.
fn content_pid(web: &WKWebView) -> Option<i32> {
    if !web.respondsToSelector(sel!(_webProcessIdentifier)) {
        return None;
    }
    // SAFETY: the object answers the selector (checked just above); it takes no argument and
    // returns a `pid_t` (an `i32`), on the main thread like every WKWebView call.
    let pid: i32 = unsafe { msg_send![web, _webProcessIdentifier] };
    // Never 0 or negative (`kill` would signal a process group, or every process), never us.
    (pid > 0 && u32::try_from(pid).is_ok_and(|p| p != std::process::id())).then_some(pid)
}

/// Kills `web`'s content process (`SIGKILL`). `false` when there is no pid to kill or the signal
/// was refused. WebKit then calls `webViewWebContentProcessDidTerminate:`, which is the
/// `ContentCrashed`.
pub(crate) fn kill_content(web: &WKWebView) -> bool {
    let Some(pid) = content_pid(web) else {
        return false;
    };
    // SAFETY: `kill` takes any pid and signal and only returns an error for a bad one; `pid` is
    // a positive pid that WebKit gave for this view's content process, not ours.
    unsafe { libc::kill(pid, libc::SIGKILL) == 0 }
}

/// Does this WebKit have `interactionState` (macOS 12+)? It is public API, but newer than the
/// oldest macOS this might run on, so it is asked for like the SPI.
pub(crate) fn has_interaction_state() -> bool {
    WKWebView::class().responds_to(sel!(interactionState))
        && WKWebView::class().responds_to(sel!(setInteractionState:))
}

/// Does this WebKit have the user style sheet SPI (`add_user_style_sheet`)?
pub(crate) fn has_user_style_sheets() -> bool {
    AnyClass::get(c"_WKUserStyleSheet")
        .is_some_and(|class| class.responds_to(sel!(initWithSource:forMainFrameOnly:)))
        && WKUserContentController::class().responds_to(sel!(_addUserStyleSheet:))
}

/// Adds `css` to `controller` as a user style sheet (main frame only), through the SPI
/// `_WKUserStyleSheet` and `-[WKUserContentController _addUserStyleSheet:]`. It applies to every
/// page the controller's views load from now on, and is not in the page's DOM or
/// `document.styleSheets`. `false` when this WebKit lacks either (nothing is added).
pub(crate) fn add_user_style_sheet(controller: &WKUserContentController, css: &str) -> bool {
    let Some(class) = AnyClass::get(c"_WKUserStyleSheet") else {
        return false;
    };
    if !class.responds_to(sel!(initWithSource:forMainFrameOnly:))
        || !controller.respondsToSelector(sel!(_addUserStyleSheet:))
    {
        return false;
    }
    let source = NSString::from_str(css);
    // SAFETY: `alloc` on a class that exists, then the initializer it answers to (checked above),
    // which takes an `NSString` and a `BOOL` and returns the new object (or nil); main thread.
    let sheet: Option<Retained<AnyObject>> = unsafe {
        let fresh: Allocated<AnyObject> = msg_send![class, alloc];
        msg_send![fresh, initWithSource: &*source, forMainFrameOnly: true]
    };
    let Some(sheet) = sheet else {
        return false;
    };
    // SAFETY: the controller answers the selector (checked above); it takes the sheet object and
    // returns nothing, and keeps the sheet; main thread like every WebKit call here.
    unsafe {
        let () = msg_send![controller, _addUserStyleSheet: &*sheet];
    }
    true
}
