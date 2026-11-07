//! What WebKit tells a view's delegate, turned into `WebEvent`s (handed to the engine's sink,
//! `EventSink`, which only queues them; the app gives them to the engine after `execute`).
//!
//! | WebKit                                             | `WebEvent`                           |
//! |----------------------------------------------------|--------------------------------------|
//! | `webView:didCommitNavigation:`                     | `Committed {url}` (+ `Title`)        |
//! | `title` (KVO), and read again at `didFinish`       | `Title` (only when it changed)       |
//! | `webView:didFinishNavigation:`                     | `LoadFinished`, then `IconLinks` (`collect`; not for a private view) |
//! | `webView:didFail(Provisional)Navigation:withError:`| `LoadFinished`, or nothing (below)   |
//! | `_webView:navigation:didSameDocumentNavigation:`   | `LoadFinished` for a load we started |
//! | `webViewWebContentProcessDidTerminate:`            | `ContentCrashed`                     |
//!
//! **Every load ends once** (the `tab.wait` contract, `Loads`). The delegate remembers the latest
//! navigation (the one `loadRequest`/`reload`/`goBack` returned, or the last that started), and
//! only the latest one's end is reported: an older navigation that a newer one superseded ends
//! with `NSURLErrorCancelled` and sends nothing, and the newer one sends the `LoadFinished`. A
//! crash ends the load in flight (`ContentCrashed`), so WebKit's later report of that navigation
//! sends nothing either. `didCommitNavigation:` is main-frame and cross-document only, so a
//! fragment or `pushState` sends no `Committed`.
//!
//! **Title.** `[decided-by-agent]` KVO on `title` (the delegate observes its own view), so a page
//! that sets `document.title` after it loaded is seen; `didCommit` and `didFinish` read it too.
//! A title is sent only when it differs from the last one sent for the view.
//!
//! Every method body runs inside `wk::guard` (R5): a panic here is reported, never unwound into
//! WebKit.

#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::ffi::c_void;

use emblem_engine::WebEvent;
use emblem_primitives::{SiteUrl, TabId};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send};
use objc2_app_kit::NSView;
use objc2_foundation::{
    NSDictionary, NSError, NSInteger, NSKeyValueObservingOptions,
    NSObjectNSKeyValueObserverRegistration, NSString, NSURLErrorCancelled, NSURLErrorDomain,
};
use objc2_web_kit::{WKFrameInfo, WKNavigation, WKNavigationDelegate, WKUIDelegate, WKWebView};

use crate::{collect, dialog, eval, wk};

/// The key path observed for titles.
const TITLE: &str = "title";

/// Which navigation is the latest, and which ones a crash already ended. Generic over the
/// navigation's identity so the rules can be tested without WebKit.
#[derive(Debug)]
pub(crate) struct Loads<N> {
    /// The latest navigation, and whether WebKit has started it as a provisional (cross-document)
    /// load yet. One the engine asked for that never starts provisionally is same-document.
    latest: Option<(N, bool)>,
    dead: Vec<N>,
}

impl<N> Default for Loads<N> {
    fn default() -> Self {
        Self {
            latest: None,
            dead: Vec::new(),
        }
    }
}

impl<N: PartialEq> Loads<N> {
    /// The engine asked for a load and WebKit named it (`loadRequest`, `reload`, `goBack`, …):
    /// it is the latest.
    pub(crate) fn requested(&mut self, nav: N) {
        self.dead.clear();
        self.latest = Some((nav, false));
    }

    /// A provisional (cross-document) navigation started: it is the latest (an unnamed one
    /// changes nothing).
    pub(crate) fn started(&mut self, nav: Option<N>) {
        if let Some(nav) = nav {
            // A new load: what the last crash ended is history (keeps `dead` bounded).
            self.dead.clear();
            self.latest = Some((nav, true));
        }
    }

    fn is_latest(&self, nav: &N) -> bool {
        self.latest.as_ref().is_some_and(|(l, _)| l == nav)
    }

    /// A navigation ended (finished, or failed; `cancelled` for `NSURLErrorCancelled`). Is that
    /// the end of the load, so `LoadFinished` goes out?
    pub(crate) fn ended(&mut self, nav: Option<N>, cancelled: bool) -> bool {
        if let Some(nav) = &nav
            && let Some(at) = self.dead.iter().position(|d| d == nav)
        {
            self.dead.remove(at);
            return false; // the crash already ended it
        }
        match (&nav, self.latest.is_some()) {
            // An older navigation: the latest one reports the end.
            (Some(nav), true) if !self.is_latest(nav) => false,
            // An unnamed one cancelled while a named one runs: superseded too.
            (None, true) if cancelled => false,
            // An unnamed one that ended otherwise ends the load; the named one must not end it
            // a second time.
            (_, true) => {
                self.latest = None;
                true
            }
            _ => true,
        }
    }

    /// A same-document navigation happened (no `didFinish` comes for it). It ends the load the
    /// engine asked for if that load never started provisionally: WebKit names the same-document
    /// navigation with a different object than `loadRequest` returned (measured), so identity
    /// cannot tell. A page's own `pushState` while nothing is pending ends nothing.
    ///
    /// Known races (both end a load early; `tab.wait` then answers before the page is there,
    /// and the next `Committed` marks the tab loading again):
    /// - a page's `pushState` between the engine's `loadRequest` and its provisional start ends
    ///   that load here;
    /// - a navigation the page starts itself (a script's `location = …`) that supersedes the
    ///   engine's load: if WebKit reports the engine's load cancelled before the page's one
    ///   starts provisionally, the engine's load is still the latest, so its cancel ends it
    ///   (`ended`), and the page's load sends its own `LoadFinished` later.
    pub(crate) fn same_document(&mut self, nav: Option<N>) -> bool {
        let ours = match (&nav, &self.latest) {
            (Some(nav), Some((latest, _))) if nav == latest => true,
            (_, Some((_, provisional))) => !provisional,
            (_, None) => false,
        };
        if ours {
            self.latest = None;
        }
        ours
    }

    /// The content process died: the load in flight is over.
    pub(crate) fn crashed(&mut self) {
        if let Some((nav, _)) = self.latest.take() {
            self.dead.push(nav);
        }
    }
}

/// A navigation, compared by identity (WebKit makes one object per navigation; holding it keeps
/// the address from being reused).
pub(crate) struct Nav(Retained<WKNavigation>);

impl Nav {
    pub(crate) fn of(nav: Option<&WKNavigation>) -> Option<Nav> {
        nav.map(|n| Nav(n.retain()))
    }
}

impl PartialEq for Nav {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(&*self.0, &*other.0)
    }
}

/// The delegate's state.
pub(crate) struct Ivars {
    tab: TabId,
    events: crate::Events,
    loads: RefCell<Loads<Nav>>,
    title: RefCell<Option<String>>,
    /// The sleep snapshot shown over a restored page until it has loaded.
    cover: RefCell<Option<Retained<NSView>>>,
    /// The content process died and no page has committed since: WebKit clears the title then,
    /// which is not the page's doing, so it is not reported (the tab keeps its title).
    crashed: Cell<bool>,
    /// Run the icon-link collector when a page has loaded (`collect`): every view but a private
    /// tab's.
    icons: bool,
}

define_class!(
    // SAFETY: NSObject is a valid superclass with no subclassing rules; the ivars are plain Rust
    // data, only touched on the main thread (`MainThreadOnly`). The protocol methods below have
    // the exact signatures WebKit declares.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "EmblemWkDelegate"]
    #[ivars = Ivars]
    pub(crate) struct Delegate;

    // SAFETY: NSObjectProtocol has no requirements beyond being an NSObject.
    unsafe impl NSObjectProtocol for Delegate {}

    // SAFETY: every method matches `WKNavigationDelegate`'s declaration (objc2-web-kit's).
    unsafe impl WKNavigationDelegate for Delegate {
        // SAFETY: `- webView:didStartProvisionalNavigation:`.
        #[unsafe(method(webView:didStartProvisionalNavigation:))]
        fn did_start(&self, _web: &WKWebView, nav: Option<&WKNavigation>) {
            wk::guard(|| {
                if let Ok(mut loads) = self.ivars().loads.try_borrow_mut() {
                    loads.started(Nav::of(nav));
                }
            });
        }

        // SAFETY: `- webView:didCommitNavigation:`.
        #[unsafe(method(webView:didCommitNavigation:))]
        fn did_commit(&self, web: &WKWebView, _nav: Option<&WKNavigation>) {
            wk::guard(|| {
                self.ivars().crashed.set(false);
                // SAFETY: a property read of a live view on the main thread.
                let url = unsafe { web.URL() }.and_then(|u| u.absoluteString());
                if let Some(url) = url.and_then(|u| SiteUrl::parse(&u.to_string()).ok()) {
                    self.send(WebEvent::Committed {
                        tab: self.ivars().tab,
                        url,
                    });
                }
                self.title_of(web);
            });
        }

        // SAFETY: `- webView:didFinishNavigation:`.
        #[unsafe(method(webView:didFinishNavigation:))]
        fn did_finish(&self, web: &WKWebView, nav: Option<&WKNavigation>) {
            wk::guard(|| {
                self.title_of(web);
                self.ended(nav, false);
                if self.ivars().icons {
                    let world = eval::isolated_world(self.mtm());
                    collect::icon_links(web, &world, self.ivars().tab, self.ivars().events.clone());
                }
            });
        }

        // SAFETY: `- webView:didFailProvisionalNavigation:withError:`.
        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        fn did_fail_provisional(&self, _web: &WKWebView, nav: Option<&WKNavigation>, error: &NSError) {
            wk::guard(|| self.ended(nav, is_cancelled(error)));
        }

        // SAFETY: `- webView:didFailNavigation:withError:`.
        #[unsafe(method(webView:didFailNavigation:withError:))]
        fn did_fail(&self, _web: &WKWebView, nav: Option<&WKNavigation>, error: &NSError) {
            wk::guard(|| self.ended(nav, is_cancelled(error)));
        }

        // SAFETY: `- webViewWebContentProcessDidTerminate:`.
        #[unsafe(method(webViewWebContentProcessDidTerminate:))]
        fn did_terminate(&self, _web: &WKWebView) {
            wk::guard(|| {
                self.ivars().crashed.set(true);
                if let Ok(mut loads) = self.ivars().loads.try_borrow_mut() {
                    loads.crashed();
                }
                self.uncover();
                self.send(WebEvent::ContentCrashed {
                    tab: self.ivars().tab,
                });
            });
        }
    }

    // SAFETY: every method matches `WKUIDelegate`'s declaration (objc2-web-kit's).
    unsafe impl WKUIDelegate for Delegate {
        // SAFETY: `- webView:runJavaScriptAlertPanelWithMessage:initiatedByFrame:completionHandler:`.
        #[unsafe(method(webView:runJavaScriptAlertPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn alert(
            &self,
            web: &WKWebView,
            message: &NSString,
            frame: &WKFrameInfo,
            done: &block2::DynBlock<dyn Fn()>,
        ) {
            // The handler is copied first: if anything after it panics, the copy's drop still
            // answers WebKit (`dialog::Answer`), so it is called exactly once.
            wk::guard(|| {
                let answer = dialog::Answer::Alert(done.copy());
                dialog::show(web, frame, message, None, answer);
            });
        }

        // SAFETY: `- webView:runJavaScriptConfirmPanelWithMessage:initiatedByFrame:completionHandler:`.
        #[unsafe(method(webView:runJavaScriptConfirmPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn confirm(
            &self,
            web: &WKWebView,
            message: &NSString,
            frame: &WKFrameInfo,
            done: &block2::DynBlock<dyn Fn(objc2::runtime::Bool)>,
        ) {
            wk::guard(|| {
                let answer = dialog::Answer::Confirm(done.copy());
                dialog::show(web, frame, message, None, answer);
            });
        }

        // SAFETY: `- webView:runJavaScriptTextInputPanelWithPrompt:defaultText:initiatedByFrame:completionHandler:`.
        #[unsafe(method(webView:runJavaScriptTextInputPanelWithPrompt:defaultText:initiatedByFrame:completionHandler:))]
        fn prompt(
            &self,
            web: &WKWebView,
            prompt: &NSString,
            default_text: Option<&NSString>,
            frame: &WKFrameInfo,
            done: &block2::DynBlock<dyn Fn(*mut NSString)>,
        ) {
            wk::guard(|| {
                let answer = dialog::Answer::Prompt(done.copy());
                let text = default_text.map(|t| t.to_string()).unwrap_or_default();
                dialog::show(web, frame, prompt, Some(text), answer);
            });
        }
    }

    impl Delegate {
        // SPI (spi.rs): WebKit calls it when the delegate has it. The last argument is the
        // `_WKSameDocumentNavigationType` (an NSInteger), not needed here.
        // SAFETY: matches `- _webView:navigation:didSameDocumentNavigation:` as WebKit's private
        // `WKNavigationDelegatePrivate` declares it.
        #[unsafe(method(_webView:navigation:didSameDocumentNavigation:))]
        fn did_same_document(&self, _web: &WKWebView, nav: Option<&WKNavigation>, _kind: NSInteger) {
            wk::guard(|| {
                let done = self
                    .ivars()
                    .loads
                    .try_borrow_mut()
                    .is_ok_and(|mut loads| loads.same_document(Nav::of(nav)));
                if done {
                    self.load_over();
                }
            });
        }

        // SAFETY: matches NSObject's (NSKeyValueObserving)
        // `- observeValueForKeyPath:ofObject:change:context:`.
        #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
        fn observe(
            &self,
            key_path: Option<&NSString>,
            object: Option<&AnyObject>,
            _change: Option<&NSDictionary>,
            _context: *mut c_void,
        ) {
            wk::guard(|| {
                let is_title = key_path.is_some_and(|k| k.to_string() == TITLE);
                if let (true, Some(web)) = (is_title, object.and_then(|o| o.downcast_ref::<WKWebView>())) {
                    self.title_of(web);
                }
            });
        }
    }
);

impl Delegate {
    /// The delegate of `tab`'s view; `icons` runs the icon-link collector after each load (off
    /// for a private tab).
    pub(crate) fn new(
        mtm: MainThreadMarker,
        tab: TabId,
        events: crate::Events,
        icons: bool,
    ) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            tab,
            events,
            loads: RefCell::new(Loads::default()),
            title: RefCell::new(None),
            cover: RefCell::new(None),
            crashed: Cell::new(false),
            icons,
        });
        // SAFETY: NSObject's `init` on a freshly allocated Delegate whose ivars are set.
        unsafe { msg_send![super(this), init] }
    }

    /// Makes this the navigation and UI delegate of `web`, and observes its title. WebKit holds
    /// delegates weakly: the engine keeps this object as long as the view.
    pub(crate) fn attach(&self, web: &WKWebView) {
        let proto = objc2::runtime::ProtocolObject::from_ref(self);
        // SAFETY: setters on a live view on the main thread; `self` outlives the view's use of it
        // (the engine detaches it before letting go of either).
        unsafe {
            web.setNavigationDelegate(Some(proto));
            web.setUIDelegate(Some(objc2::runtime::ProtocolObject::from_ref(self)));
            web.addObserver_forKeyPath_options_context(
                self,
                &NSString::from_str(TITLE),
                NSKeyValueObservingOptions::New,
                std::ptr::null_mut(),
            );
        }
    }

    /// Undoes `attach`: no more callbacks from `web`.
    pub(crate) fn detach(&self, web: &WKWebView) {
        // SAFETY: `attach` added exactly this observer for this key path, once; the setters take
        // nil.
        unsafe {
            web.removeObserver_forKeyPath(self, &NSString::from_str(TITLE));
            web.setNavigationDelegate(None);
            web.setUIDelegate(None);
        }
    }

    /// The engine asked for a load and WebKit named it.
    pub(crate) fn requested(&self, nav: &WKNavigation) {
        if let Ok(mut loads) = self.ivars().loads.try_borrow_mut() {
            loads.requested(Nav(nav.retain()));
        }
    }

    /// Shows `cover` over the page until it has loaded (a sleep snapshot).
    pub(crate) fn cover_with(&self, cover: Retained<NSView>) {
        self.uncover();
        if let Ok(mut slot) = self.ivars().cover.try_borrow_mut() {
            *slot = Some(cover);
        }
    }

    fn uncover(&self) {
        let cover = self
            .ivars()
            .cover
            .try_borrow_mut()
            .ok()
            .and_then(|mut c| c.take());
        if let Some(cover) = cover {
            cover.removeFromSuperview();
        }
    }

    fn ended(&self, nav: Option<&WKNavigation>, cancelled: bool) {
        let done = self
            .ivars()
            .loads
            .try_borrow_mut()
            .is_ok_and(|mut loads| loads.ended(Nav::of(nav), cancelled));
        if done {
            self.load_over();
        }
    }

    /// The load is over: the restore cover goes and `LoadFinished` goes out. Every
    /// `LoadFinished` of a view is sent here, so none can leave the cover up.
    pub(crate) fn load_over(&self) {
        self.uncover();
        self.send(WebEvent::LoadFinished {
            tab: self.ivars().tab,
        });
    }

    /// Sends `Title` if the view's title is not the one sent last.
    fn title_of(&self, web: &WKWebView) {
        if self.ivars().crashed.get() {
            return;
        }
        // SAFETY: a property read of a live view on the main thread.
        let title = unsafe { web.title() }
            .map(|t| t.to_string())
            .unwrap_or_default();
        let changed = match self.ivars().title.try_borrow_mut() {
            Ok(mut last) if last.as_deref() != Some(title.as_str()) => {
                *last = Some(title.clone());
                true
            }
            _ => false,
        };
        if changed {
            self.send(WebEvent::Title {
                tab: self.ivars().tab,
                title,
            });
        }
    }

    pub(crate) fn send(&self, event: WebEvent) {
        // The app's sink only queues it (see `EventSink`).
        (self.ivars().events)(event);
    }
}

/// `NSURLErrorCancelled` in `NSURLErrorDomain`: what a superseded navigation fails with.
fn is_cancelled(error: &NSError) -> bool {
    // SAFETY: reading an immutable framework constant.
    let domain = unsafe { NSURLErrorDomain };
    error.code() == NSURLErrorCancelled && *error.domain() == *domain
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_load_ends_once() {
        let mut l = Loads::default();
        l.requested(1);
        l.started(Some(1));
        assert!(l.ended(Some(1), false));
        // A later, unknown report (a page-started load the engine did not name) still reports:
        // the engine marks a page's own navigation loading at `Committed`.
        assert!(l.ended(None, false));
    }

    #[test]
    fn a_superseded_load_sends_nothing_and_the_new_one_ends_it() {
        let mut l = Loads::default();
        l.requested(1);
        l.started(Some(1));
        l.requested(2);
        assert!(!l.ended(Some(1), true), "cancelled by the newer load");
        l.started(Some(2));
        assert!(l.ended(Some(2), false));
        // An older one that ends for another reason while a newer one runs: also nothing.
        l.started(Some(3));
        l.started(Some(4));
        assert!(!l.ended(Some(3), false));
        assert!(!l.ended(None, true));
        assert!(l.ended(Some(4), false));
    }

    #[test]
    fn an_unnamed_end_ends_the_named_load_once() {
        let mut l = Loads::default();
        l.requested(1);
        l.started(Some(1));
        assert!(
            l.ended(None, false),
            "WebKit reported the end without naming it"
        );
        assert!(!l.same_document(Some(5)), "nothing is pending any more");
        assert!(
            l.ended(Some(1), false),
            "an unknown late report still reports (no latest)"
        );
    }

    #[test]
    fn a_new_load_forgets_what_the_crash_ended() {
        let mut l = Loads::default();
        l.requested(1);
        l.crashed();
        assert_eq!(l.dead.len(), 1);
        l.requested(2);
        assert!(l.dead.is_empty(), "requested clears it");
        l.crashed();
        l.started(Some(3));
        assert!(l.dead.is_empty(), "started clears it");
    }

    /// The selector in `define_class!` cannot name the constant, so this ties the two.
    #[test]
    fn the_delegate_has_the_same_document_spi_method() {
        let name = std::ffi::CString::new(crate::spi::SAME_DOCUMENT).unwrap();
        let sel = objc2::runtime::Sel::register(&name);
        assert!(<Delegate as objc2::ClassType>::class().responds_to(sel));
    }

    #[test]
    fn a_cancel_that_nothing_superseded_still_ends_the_load() {
        let mut l = Loads::default();
        l.requested(1);
        l.started(Some(1));
        assert!(l.ended(Some(1), true), "stopLoading or a policy cancel");
    }

    #[test]
    fn a_crash_ends_the_load_in_flight() {
        let mut l = Loads::default();
        l.requested(1);
        l.started(Some(1));
        l.crashed();
        assert!(!l.ended(Some(1), false), "the crash already ended it");
        l.requested(2);
        l.started(Some(2));
        assert!(
            l.ended(Some(2), false),
            "a reload after the crash ends normally"
        );
    }

    #[test]
    fn same_document_ends_only_the_load_we_wait_for() {
        let mut l = Loads::default();
        assert!(!l.same_document(Some(1)), "pushState: nothing pending");
        // The engine's fragment load: WebKit reports it under another object (9).
        l.requested(2);
        assert!(l.same_document(Some(9)));
        assert!(!l.same_document(Some(9)), "only once");
        // A cross-document load in flight is not ended by the page's pushState.
        l.requested(3);
        l.started(Some(3));
        assert!(!l.same_document(Some(8)));
        assert!(!l.same_document(None));
        // ... but by its own same-document end (a history move back to a pushState entry).
        assert!(l.same_document(Some(3)));
    }
}
