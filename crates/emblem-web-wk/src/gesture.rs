//! The pop-up gesture ledger (inv #9): when did the person last click or press a key on a page?
//!
//! - A user script in the isolated world (`eval::WORLD_NAME`, every frame, from document start)
//!   listens on `window`, in the capture phase, to `pointerdown`, `mousedown` and `keydown`. For a
//!   trusted event only (`event.isTrusted`: the person's, not one a page dispatched), and not a
//!   key held down (`keydown` with `repeat`: one press is one gesture, however long it is held),
//!   it posts to the script message handler `HANDLER_NAME`, at most once per `POST_EVERY_MS`.
//!   `click` is not one: it follows the `mousedown` (or the Enter or Space `keydown`) of the same
//!   press, which already counted, and counting it again would give one press a second gesture
//!   once the throttle's 100 ms are over (a slow click).
//! - The handler is added to the isolated world only (`addScriptMessageHandler:contentWorld:
//!   name:`), so the page's own scripts do not see it: `window.webkit.messageHandlers` has no
//!   `emblemGesture` there, and a post throws (WindowServer test
//!   `page_cannot_post_to_gesture_handler`). The handler marks the view that posted
//!   (`WKScriptMessage.webView`, whose navigation delegate is our `Delegate`): `Ledger::mark`.
//! - `Delegate` keeps one `Ledger` per view: an `Opened` or `ExternalScheme` has `gesture` when
//!   the opener's last mark is within `popups::GESTURE_WINDOW_MS`, and sending one with
//!   `gesture: true` spends the mark (`Ledger::take`): one pop-up (or other app) per click or
//!   key, as in Chrome, so a page cannot turn one click into a hundred windows.
//!
//! - A gesture vouches for **one** page download (`Ledger::take_download`; whole-branch review F-2):
//!   a script can click any number of `<a download>` links inside the window, and the first is the
//!   person's, the others ask. It does not spend the mark for a pop-up, so one click may still open
//!   a window and download a file. A navigation that follows a gesture takes the download too
//!   (`Loads::will_start`), so one click is one navigation or one file.
//!
//! The handler's callback runs inside `wk::guard` (R5).

#![allow(unsafe_code)]

use std::cell::Cell;
use std::time::{Duration, Instant};

use emblem_domain::popups::GESTURE_WINDOW_MS;
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_foundation::NSString;
use objc2_web_kit::{
    WKContentWorld, WKScriptMessage, WKScriptMessageHandler, WKUserContentController, WKUserScript,
    WKUserScriptInjectionTime,
};

use crate::delegates::Delegate;
use crate::wk;

/// The name of the script message handler (in the isolated world only).
pub const HANDLER_NAME: &str = "emblemGesture";

/// The script posts at most once per this many milliseconds.
pub const POST_EVERY_MS: u64 = 100;

/// The ledger script (see the module docs). It reads nothing of the page and sends nothing but
/// the bare fact of a gesture.
pub(crate) const GESTURE_SCRIPT: &str = r#"(() => {
  let last = 0;
  const post = (e) => {
    if (!e.isTrusted) return;
    if (e.type === 'keydown' && e.repeat) return;
    const now = Date.now();
    if (now - last < 100) return;
    last = now;
    try { window.webkit.messageHandlers.emblemGesture.postMessage(1); } catch (_) {}
  };
  for (const type of ['pointerdown', 'mousedown', 'keydown']) {
    window.addEventListener(type, post, { capture: true, passive: true });
  }
})();"#;

/// The page downloads one gesture vouches for: one click, one download (whole-branch review F-2).
/// A page can make any number of `<a download>` activations inside the window; the first is the
/// person's, the others ask (`dialog::Desk`, at most `MAX_PER_VIEW` of them).
const TRUSTED_DOWNLOADS_PER_GESTURE: u32 = 1;

/// When a view last saw a gesture. Main thread only (a `Cell`).
#[derive(Debug, Default)]
pub(crate) struct Ledger {
    last: Cell<Option<Instant>>,
    /// How many page downloads the last gesture has vouched for (`take_download`).
    downloads: Cell<u32>,
}

impl Ledger {
    /// The person clicked or pressed a key at `now`: a new gesture, with none of its downloads
    /// used.
    pub(crate) fn mark(&self, now: Instant) {
        self.last.set(Some(now));
        self.downloads.set(0);
    }

    /// May a page download (or a navigation that may become one) start with the person's word?
    /// Yes for the first one within `GESTURE_WINDOW_MS` of the last gesture, no for the second
    /// and later ones of the same gesture, which ask. It does not spend the gesture for a
    /// pop-up: one click may open a window and download a file (`take` is the pop-up's).
    pub(crate) fn take_download(&self, now: Instant) -> bool {
        if !self.recent(now) || self.downloads.get() >= TRUSTED_DOWNLOADS_PER_GESTURE {
            return false;
        }
        self.downloads.set(self.downloads.get().saturating_add(1));
        true
    }

    /// Was the last gesture within `GESTURE_WINDOW_MS` of `now`? If so it is spent: the next
    /// call says no until the person clicks or presses a key again.
    pub(crate) fn take(&self, now: Instant) -> bool {
        let recent = self.recent(now);
        if recent {
            self.last.set(None);
        }
        recent
    }

    /// Was the last gesture within `GESTURE_WINDOW_MS` of `now`?
    pub(crate) fn recent(&self, now: Instant) -> bool {
        self.last.get().is_some_and(|at| {
            now.checked_duration_since(at)
                .is_some_and(|d| d <= Duration::from_millis(GESTURE_WINDOW_MS))
        })
    }
}

define_class!(
    // SAFETY: NSObject is a valid superclass with no subclassing rules; no ivars; main thread
    // only. The protocol method has the exact signature WebKit declares.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "EmblemWkGestureHandler"]
    pub(crate) struct GestureHandler;

    // SAFETY: NSObjectProtocol has no requirements beyond being an NSObject.
    unsafe impl NSObjectProtocol for GestureHandler {}

    // SAFETY: matches `WKScriptMessageHandler`'s declaration (objc2-web-kit's).
    unsafe impl WKScriptMessageHandler for GestureHandler {
        // SAFETY: `- userContentController:didReceiveScriptMessage:`.
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn did_receive(&self, _controller: &WKUserContentController, message: &WKScriptMessage) {
            wk::guard(|| {
                // SAFETY: a property read of a live message on the main thread.
                let Some(web) = (unsafe { message.webView() }) else {
                    return;
                };
                // SAFETY: a property read of a live view on the main thread.
                let delegate = unsafe { web.navigationDelegate() };
                if let Some(delegate) = delegate.as_deref().and_then(|d| {
                    AsRef::<objc2::runtime::AnyObject>::as_ref(d).downcast_ref::<Delegate>()
                }) {
                    delegate.mark_gesture();
                }
            });
        }
    }
);

impl GestureHandler {
    pub(crate) fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: NSObject's `init` on a freshly allocated object.
        unsafe { msg_send![super(this), init] }
    }
}

/// Puts the ledger in `controller`: the script, and `handler` under `HANDLER_NAME`, both in
/// `world`. Once per controller: WebKit throws if a name is added twice, so a configuration
/// WebKit hands over for a new window (which shares its opener's controller) is never given it
/// again.
pub(crate) fn install(
    mtm: MainThreadMarker,
    controller: &WKUserContentController,
    handler: &GestureHandler,
    world: &WKContentWorld,
) {
    // SAFETY: WKUserScript's initializer on a fresh allocation with live arguments, on the main
    // thread.
    let script = unsafe {
        WKUserScript::initWithSource_injectionTime_forMainFrameOnly_inContentWorld(
            WKUserScript::alloc(mtm),
            &NSString::from_str(GESTURE_SCRIPT),
            WKUserScriptInjectionTime::AtDocumentStart,
            false,
            world,
        )
    };
    let handler = objc2::runtime::ProtocolObject::from_ref(handler);
    // SAFETY: live objects on the main thread; the name is added to this controller only here,
    // once, when its configuration is made (`config::configuration`).
    unsafe {
        controller.addUserScript(&script);
        controller.addScriptMessageHandler_contentWorld_name(
            handler,
            world,
            &NSString::from_str(HANDLER_NAME),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gesture_counts_for_one_second() {
        let ledger = Ledger::default();
        let t0 = Instant::now();
        assert!(!ledger.recent(t0), "none yet");
        ledger.mark(t0);
        assert!(ledger.recent(t0));
        assert!(ledger.recent(t0 + Duration::from_millis(GESTURE_WINDOW_MS)));
        assert!(!ledger.recent(t0 + Duration::from_millis(GESTURE_WINDOW_MS + 1)));
    }

    #[test]
    fn a_gesture_is_taken_once() {
        let ledger = Ledger::default();
        let t0 = Instant::now();
        ledger.mark(t0);
        assert!(ledger.take(t0 + Duration::from_millis(10)));
        assert!(!ledger.take(t0 + Duration::from_millis(20)), "spent");
        assert!(!ledger.recent(t0 + Duration::from_millis(20)));
        ledger.mark(t0 + Duration::from_millis(30));
        assert!(
            ledger.take(t0 + Duration::from_millis(40)),
            "a new click, a new one"
        );
        // A stale mark is not taken, and stays stale.
        ledger.mark(t0);
        assert!(!ledger.take(t0 + Duration::from_millis(GESTURE_WINDOW_MS + 1)));
    }

    /// Whole-branch review F-2: within the window, a gesture vouches for one page download, not for
    /// every `<a download>` a script clicks.
    #[test]
    fn a_gesture_vouches_for_one_trusted_download() {
        let ledger = Ledger::default();
        let t0 = Instant::now();
        assert!(!ledger.take_download(t0), "no gesture, no download");
        ledger.mark(t0);
        assert!(ledger.take_download(t0 + Duration::from_millis(10)));
        // The other 199 clicks of the same gesture are not the person's.
        for n in 0..199 {
            assert!(
                !ledger.take_download(t0 + Duration::from_millis(20 + n)),
                "the second and later downloads of one gesture"
            );
        }
        // A new click, a new one (and only one).
        ledger.mark(t0 + Duration::from_millis(300));
        assert!(ledger.take_download(t0 + Duration::from_millis(310)));
        assert!(!ledger.take_download(t0 + Duration::from_millis(320)));
        // A stale gesture vouches for nothing.
        ledger.mark(t0 + Duration::from_millis(400));
        assert!(!ledger.take_download(t0 + Duration::from_millis(400 + GESTURE_WINDOW_MS + 1)));
    }

    /// The ruling that a click may open a pop-up and start a download stays: a trusted download
    /// does not spend the gesture, so the pop-up after it still has it. (A pop-up first spends it,
    /// as before: the download after it asks.)
    #[test]
    fn a_trusted_download_leaves_the_gesture_for_a_popup() {
        let ledger = Ledger::default();
        let t0 = Instant::now();
        ledger.mark(t0);
        assert!(ledger.take_download(t0 + Duration::from_millis(10)));
        assert!(
            ledger.take(t0 + Duration::from_millis(20)),
            "the pop-up of the same click"
        );
        assert!(!ledger.take(t0 + Duration::from_millis(30)), "one pop-up");
        ledger.mark(t0 + Duration::from_millis(40));
        assert!(ledger.take(t0 + Duration::from_millis(50)));
        assert!(
            !ledger.take_download(t0 + Duration::from_millis(60)),
            "a pop-up that took the gesture first leaves the download to ask"
        );
    }

    #[test]
    fn the_script_checks_trust_throttles_and_posts_only_to_its_handler() {
        assert!(GESTURE_SCRIPT.contains("if (!e.isTrusted) return;"));
        assert!(GESTURE_SCRIPT.contains("if (e.type === 'keydown' && e.repeat) return;"));
        assert!(GESTURE_SCRIPT.contains(&format!("now - last < {POST_EVERY_MS}")));
        assert!(GESTURE_SCRIPT.contains(&format!("messageHandlers.{HANDLER_NAME}.postMessage")));
        for event in ["'pointerdown'", "'mousedown'", "'keydown'"] {
            assert!(GESTURE_SCRIPT.contains(event), "{event}");
        }
        // A click is not a gesture of its own: it follows the press that already counted.
        assert!(!GESTURE_SCRIPT.contains("'click'"));
        for forbidden in ["fetch(", "XMLHttpRequest", "document.", "e.target", "e.key"] {
            assert!(!GESTURE_SCRIPT.contains(forbidden), "{forbidden}");
        }
    }
}
