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
//! - `-[WKNavigationDelegate _webView:navigation:didSameDocumentNavigation:]`: not a call but a
//!   private delegate method WebKit calls when it has one (`delegates.rs`). A same-document
//!   navigation (a fragment, `pushState`) gets no `didFinishNavigation:`, so this is how a
//!   `Navigate` to `#frag` that the engine started still ends in `LoadFinished`. Without it such
//!   a load ends only through `tab.wait`'s timeout.

#![allow(unsafe_code)]

use objc2::runtime::NSObjectProtocol;
use objc2::{ClassType, msg_send, sel};
use objc2_web_kit::WKWebView;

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
