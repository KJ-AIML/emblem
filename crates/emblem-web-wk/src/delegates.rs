//! What WebKit tells a view's delegate, turned into `WebEvent`s (handed to the engine's sink,
//! `EventSink`, which only queues them; the app gives them to the engine after `execute`).
//!
//! | WebKit                                             | `WebEvent`                           |
//! |----------------------------------------------------|--------------------------------------|
//! | `webView:didCommitNavigation:`                     | `Committed {url}` (+ `Title`); an address over 2 MiB that still commits (the backstop): the load is stopped and the page is reported as its site |
//! | `title` (KVO), and read again at `didFinish`       | `Title` (only when it changed)       |
//! | `webView:didFinishNavigation:`                     | `LoadFinished`, then `IconLinks` (`collect`; not for a private view) |
//! | `webView:didFail(Provisional)Navigation:withError:`| `LoadFinished`, or nothing (below); a provisional one that ends the load: `LoadFailed {why}` first, when `load_failure` gives a reason (not for a cancel, a download, a certificate, a reading view) |
//! | `_webView:navigation:didSameDocumentNavigation:`   | `LoadFinished` for a load we started |
//! | `_webView:willCloseLocalInspector:` (UI, SPI)      | nothing: developer extras go off (P3e F1) |
//! | `webViewWebContentProcessDidTerminate:`            | `ContentCrashed`                     |
//! | `webView:decidePolicyForNavigationAction:decisionHandler:` | allow; an address over 2 MiB (`text::MAX_COMMITTED_URL_UNITS`): cancel, before any copy; `shouldPerformDownload` (`<a download>`): `.download`; a ⌘- or middle click on a link: cancel, `Opened {surface: None}`; a scheme for another app: cancel, `ExternalScheme` |
//! | (every main-frame navigation and its end)           | the Curtain's sheet for the page's host (`curtain`): put on at the policy decision of an allowed `http(s)` navigation, checked again at commit, at the end of a load and after a failed one |
//! | `webView:decidePolicyForNavigationResponse:decisionHandler:` | a main-frame response the page cannot show, or `Content-Disposition: attachment`: `.download`; else allow |
//! | `webView:navigation{Action,Response}:didBecomeDownload:` | the download is `download`'s (`DownloadStarted` when its file is chosen); a response's load ends there (`LoadFinished`, once) |
//! | `webView:createWebViewWithConfiguration:…` (UI)    | after "Open … in New Tab" in the context menu (`context_menu`): nil and `Opened {surface: None, gesture: true, background: true}`; after "Download …" there: nil and a download (`startDownloadUsingRequest:`); with a gesture, or from a site on the allow list, and room: a pending view (`popup`), `Opened {surface}`; else nil and `Opened {surface: None}`; a URL for another app: nil and `ExternalScheme` |
//! | `willOpenMenu:withEvent:` (the view, `context_menu::PageView`) | the context menu's new-window and download items are changed (or dropped) before it shows (`context_menu`) |
//! | `webViewDidClose:` (UI, `window.close()`)          | `CloseRequested`; for a pending view: it is dropped (`Popups::close_by_page`) |
//! | `webView:runJavaScript{Alert,Confirm,TextInput}Panel…` (UI) | `Dialog` (`Alert`, `Confirm`, `Prompt`): the handler is kept (`dialog::Desk`), the delegate returns at once |
//! | `webView:didReceiveAuthenticationChallenge:completionHandler:` | HTTP Basic or Digest: `Dialog {BasicAuth}`; a server trust: let through (this machine, a site let through this run), default handling (trusted), or `Dialog {CertError}` (`dialog`); anything else: default handling |
//! | camera, microphone (UI) | `Dialog {Permission}` (#80): the handler is kept (`dialog::Desk`); the engine refuses at once while `flags.site_permissions` is off, grants an allowed site, else asks the person |
//! | `webView:runOpenPanelWithParameters:…` (UI) | nothing: the system's file window, as a sheet (`files`) |
//! | location (UI) | nothing: the delegate denies |
//!
//! **Camera and microphone (#80).** `webView:requestMediaCapturePermissionForOrigin:
//! initiatedByFrame:type:decisionHandler:` keeps its handler as a dialog (`Handler::Permission`)
//! and the engine answers it: **Allow** grants, anything else (and a drop) denies. With
//! `flags.site_permissions` off the engine refuses at once, as before (R6). **macOS asks first:**
//! WebKit asks macOS (TCC, `requestAVCaptureAccessForType`) before it asks the delegate whenever the
//! app's camera/microphone status is still unknown, and the bundle's `Info.plist` has
//! `NSCameraUsageDescription` / `NSMicrophoneUsageDescription` (`xtask/src/bundle.rs`). So the
//! first `getUserMedia` of any page on a machine raises macOS's own "Emblem would like to access
//! the camera" sheet, and then Emblem's own question for the site. A **Don't Allow** there leaves
//! WebKit to refuse the page without asking the delegate.
//!
//! **What is in use** (#80) is `live_work`'s: `WebEvent::InUse`, shown in the window with a **Stop**.
//!
//! **Location: Emblem never grants it** (R6). One public delegate method answers deny:
//! - `webView:requestGeolocationPermissionForOrigin:initiatedByFrame:decisionHandler:` (location,
//!   public on this macOS). It only makes WebKit's own default explicit: with no location method
//!   WebKit on macOS completes the request with "no", and a "no" never starts CoreLocation, so no
//!   system question comes (the location usage sentence is never shown).
//!
//! **Screen (`getDisplayMedia`): macOS asks, not Emblem.** By WebKit's source (`UIDelegate.mm`,
//! `DisplayCaptureSessionManager.mm`, read 2026-12-28), a click on the page opens the system's own
//! picker and the page gets the screen or window the person picks there, that time only, whether or
//! not the delegate answers the private method. `flags.site_permissions` has no part in it. Until
//! that day this said WebKit refuses it; with WebKit's test devices, which skip the picker, a page
//! got a screen in the released 0.1.7. The private selectors that ask the same (screen, and the two
//! older location ones) are not answered: a private selector would change nothing here and its
//! block type is checked on one OS build only. The two methods' signatures were compared with the shipping
//! protocol's extended encodings on macOS 27.2 (build 26B123, WebKit 22625.2.8.11.9), with an ObjC
//! probe. Window test: `media_and_location_are_denied_by_the_delegate`.
//!
//! **A reading view** (`reader_view`) has the same delegate with `reader` set, and lets almost
//! nothing through: its one first load (the generated page) is allowed and every other navigation
//! of any frame is cancelled (`reader_view::Gate`), a response is allowed only for the main frame,
//! no window opens (`webView:createWebView…` answers nil, no `Opened`), a sign-in is cancelled, no
//! icon is collected, and what it reports about its page is not sent: no `Committed` (the page's
//! base address is the source's, not the tab's) and no `Title`. `LoadFinished` and `ContentCrashed`
//! are.
//!
//! **Dialogs never block** (`dialog`). Every handler is answered exactly once: by
//! `Effect::AnswerDialog`, or with a cancel when the page commits a new page (`didCommit`), its
//! process dies, or the view goes (`detach`).
//!
//! **Pages that open tabs (inv #9).** `gesture` in `Opened` and `ExternalScheme` is the view's
//! ledger (`gesture::Ledger`): a trusted click or key on the page within
//! `popups::GESTURE_WINDOW_MS`, spent by the event that uses it (one window per gesture). A
//! window opened without one gets no view: WebKit gets nil, nothing loads, and the engine hears
//! `Opened {surface: None}` (it lists the pop-up as blocked, or opens it itself for an allowed
//! site, without the `window.opener` link). A ⌘-click (⇧⌘: in front) or a middle click on a link counts only
//! with such a gesture: a page that dispatches its own click with `metaKey` set gets an ordinary
//! navigation, not a background tab. Schemes a web view loads itself (`http`, `https`, `about`,
//! `data`, `blob`, `file`, `javascript`) are allowed as before; `emblem:` is cancelled (no web
//! view ever shows an internal page); any other is cancelled and reported as
//! `ExternalScheme` (the engine decides).
//!
//! **A pending view** (one WebKit made us create for a window, `popup`) has no tab yet: what it
//! reports is held (titles coalesced, at most `HELD_CAP`), then sent under its tab when the
//! engine adopts it (`adopt`). It opens no window itself and runs no icon collector.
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

use std::rc::Weak;
use std::time::{Duration, Instant};

use block2::RcBlock;
use emblem_domain::ExternalUrl;
use emblem_domain::dialogs::{self, cert_excused};
use emblem_domain::popups::GESTURE_WINDOW_MS;
use emblem_domain::{Capture, DialogKind, InUse, LoadFailure};
use emblem_engine::WebEvent;
use emblem_engine::cmds::AgentAction;
use emblem_primitives::SurfaceId;
use emblem_primitives::{SiteUrl, TabId};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send};
use objc2_app_kit::{NSApplication, NSEventModifierFlags, NSMenu, NSView};
use objc2_foundation::{
    NSArray, NSDictionary, NSError, NSHTTPURLResponse, NSInteger, NSKeyValueObservingOptions,
    NSObjectNSKeyValueObserverRegistration, NSString, NSURL, NSURLAuthenticationChallenge,
    NSURLAuthenticationMethodHTTPBasic, NSURLAuthenticationMethodHTTPDigest, NSURLCredential,
    NSURLErrorCallIsActive, NSURLErrorCancelled, NSURLErrorCannotConnectToHost,
    NSURLErrorCannotFindHost, NSURLErrorClientCertificateRequired, NSURLErrorDNSLookupFailed,
    NSURLErrorDataNotAllowed, NSURLErrorDomain, NSURLErrorFailingURLErrorKey,
    NSURLErrorFileDoesNotExist, NSURLErrorFileOutsideSafeArea, NSURLErrorInternationalRoamingOff,
    NSURLErrorNotConnectedToInternet, NSURLErrorSecureConnectionFailed, NSURLErrorTimedOut,
    NSURLErrorUserAuthenticationRequired, NSURLErrorUserCancelledAuthentication, NSURLRequest,
    NSURLSessionAuthChallengeDisposition,
};
use objc2_web_kit::{
    WKDownload, WKFrameInfo, WKMediaCaptureType, WKNavigation, WKNavigationAction,
    WKNavigationActionPolicy, WKNavigationDelegate, WKNavigationResponse,
    WKNavigationResponsePolicy, WKNavigationType, WKOpenPanelParameters, WKPermissionDecision,
    WKSecurityOrigin, WKUIDelegate, WKWebView, WKWebViewConfiguration, WKWindowFeatures,
};

use crate::context_menu;
use crate::curtain::{self, Answer, Curtain, Slot};
use crate::dialog::{Desk, Handler, Once};
use crate::files::{Answer as FilesAnswer, Picker, Wanted};
use crate::gesture::{Ledger, MenuChoice, WindowPlan, window_plan};
use crate::live_work;
use crate::popup::Popups;
use crate::reader_view::Gate;
use crate::{collect, dialog, eval, wk};

/// At most this many events are held for a pending view (titles are coalesced first).
pub(crate) const HELD_CAP: usize = 32;

/// The tab a held event names until its view is adopted (`retarget` replaces it).
pub(crate) const NO_TAB: TabId = TabId(0);

/// The middle mouse button, as `WKNavigationAction.buttonNumber` counts (AppKit's numbering).
const MIDDLE_BUTTON: isize = 2;

/// What the delegate answers a page asking for the location: deny
/// (R6; module docs).
const PERMISSION: WKPermissionDecision = WKPermissionDecision::Deny;

/// What a navigation's scheme is to a web view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scheme {
    /// One WebKit loads itself: allow.
    Web,
    /// `emblem:`: no web view shows an internal page. Cancel, say nothing.
    Ours,
    /// Another app's: cancel, `ExternalScheme`.
    Other,
}

/// `scheme` (lower case) as a navigation sees it.
pub(crate) fn classify(scheme: &str) -> Scheme {
    match scheme {
        "" | "http" | "https" | "about" | "data" | "blob" | "file" | "javascript" => Scheme::Web,
        "emblem" => Scheme::Ours,
        _ => Scheme::Other,
    }
}

/// `e` with `tab` in the place of the tab it named (a held event of a pending view).
pub(crate) fn retarget(e: WebEvent, tab: TabId) -> WebEvent {
    match e {
        WebEvent::Committed { url, .. } => WebEvent::Committed { tab, url },
        WebEvent::Title { title, .. } => WebEvent::Title { tab, title },
        WebEvent::LoadFinished { .. } => WebEvent::LoadFinished { tab },
        WebEvent::ContentCrashed { .. } => WebEvent::ContentCrashed { tab },
        WebEvent::LoadFailed { url, why, .. } => WebEvent::LoadFailed { tab, url, why },
        WebEvent::IconLinks { page, links, .. } => WebEvent::IconLinks { tab, page, links },
        WebEvent::ExternalScheme { url, gesture, .. } => {
            WebEvent::ExternalScheme { tab, url, gesture }
        }
        WebEvent::Dialog {
            id, kind, origin, ..
        } => WebEvent::Dialog {
            tab,
            id,
            kind,
            origin,
        },
        WebEvent::DownloadStarted {
            id,
            url,
            name,
            path,
            no_pause,
            ..
        } => WebEvent::DownloadStarted {
            tab,
            id,
            url,
            name,
            path,
            no_pause,
        },
        WebEvent::CloseRequested { .. } => WebEvent::CloseRequested { tab },
        WebEvent::PipChanged { active, .. } => WebEvent::PipChanged { tab, active },
        WebEvent::Sound { playing, .. } => WebEvent::Sound { tab, playing },
        WebEvent::InUse { what, .. } => WebEvent::InUse { tab, what },
        other => other,
    }
}

/// Holds `e` for a pending view: a title replaces the one held before it; past `HELD_CAP` a new
/// event is dropped (`false`).
pub(crate) fn hold(held: &mut Vec<WebEvent>, e: WebEvent) -> bool {
    if matches!(e, WebEvent::Title { .. }) {
        held.retain(|h| !matches!(h, WebEvent::Title { .. }));
    }
    let room = held.len() < HELD_CAP;
    if room {
        held.push(e);
    }
    room
}

/// WebKit's decision handler for one navigation: answered once, `Allow` on drop if nothing
/// answered it (a panic), so WebKit never waits for ever.
struct Decide(Option<RcBlock<dyn Fn(WKNavigationActionPolicy)>>);

impl Decide {
    fn answer(&mut self, policy: WKNavigationActionPolicy) {
        if let Some(handler) = self.0.take() {
            handler.call((policy,));
        }
    }
}

impl Drop for Decide {
    fn drop(&mut self) {
        wk::guard(|| self.answer(WKNavigationActionPolicy::Allow));
    }
}

/// WebKit's decision handler for one navigation response: answered once, `Allow` on drop.
struct DecideResponse(Option<RcBlock<dyn Fn(WKNavigationResponsePolicy)>>);

impl DecideResponse {
    fn answer(&mut self, policy: WKNavigationResponsePolicy) {
        if let Some(handler) = self.0.take() {
            handler.call((policy,));
        }
    }
}

impl Drop for DecideResponse {
    fn drop(&mut self) {
        wk::guard(|| self.answer(WKNavigationResponsePolicy::Allow));
    }
}

/// Is a main-frame response a download? One the page cannot show, or one that asks to be saved
/// (`Content-Disposition: attachment`).
pub(crate) fn response_is_download(main_frame: bool, can_show: bool, attachment: bool) -> bool {
    main_frame && (!can_show || attachment)
}

/// The key path observed for titles.
const TITLE: &str = "title";

/// Which navigation is the latest, and which ones a crash already ended. Generic over the
/// navigation's identity so the rules can be tested without WebKit.
#[derive(Debug)]
pub(crate) struct Loads<N> {
    /// The latest navigation, and whether WebKit has started it as a provisional (cross-document)
    /// load yet. One the engine asked for that never starts provisionally is same-document.
    latest: Option<(N, bool)>,
    /// The latest navigation is the one the engine asked for (`requested`), not one the page
    /// started itself.
    ours: bool,
    dead: Vec<N>,
    /// The server (`server_key`) of the main-frame navigation in flight, from its policy decision
    /// (and its redirects) until it commits or ends: the only one a certificate question may be
    /// about (`asks_about`).
    main: Option<String>,
    /// The next navigation to start follows a gesture on the page (its policy decision said so,
    /// `will_start`). Taken by the next start; also dropped when the engine asks for a load, when
    /// the decided navigation becomes a download and when the page crashes, so a decision whose
    /// navigation never started lends its gesture to no later one (Task 17).
    pending_gesture: bool,
    /// The latest navigation followed a gesture on the page. It is the navigation's own, fixed
    /// when it starts: a redirect is the same navigation and keeps it, and a navigation the page
    /// starts later is another one that has to earn its own (`gesture_load`).
    gesture: bool,
}

impl<N> Default for Loads<N> {
    fn default() -> Self {
        Self {
            latest: None,
            ours: false,
            dead: Vec::new(),
            main: None,
            pending_gesture: false,
            gesture: false,
        }
    }
}

impl<N: PartialEq> Loads<N> {
    /// The engine asked for a load and WebKit named it (`loadRequest`, `reload`, `goBack`, …):
    /// it is the latest.
    pub(crate) fn requested(&mut self, nav: N) {
        self.dead.clear();
        self.latest = Some((nav, false));
        self.ours = true;
        self.gesture = false;
        // A page's decision that never started is not this load's (Task 17).
        self.pending_gesture = false;
    }

    /// The policy decision of a main-frame navigation says whether a gesture on the page came
    /// just before it: the navigation that starts next has it (`started`). A redirect's own
    /// decision comes after its navigation started, and no other starts for it, so it changes
    /// nothing that matters.
    pub(crate) fn will_start(&mut self, gesture: bool) {
        self.pending_gesture = gesture;
    }

    /// Does the load in flight follow a gesture on the page? Its redirects count, since they are
    /// the same navigation; a navigation a script starts later is not it (it starts on its own,
    /// with the gesture it has then), whether or not this one has finished loading.
    pub(crate) fn gesture_load(&self) -> bool {
        self.latest.is_some() && self.gesture
    }

    /// The load in flight is the first of a window a click opened (`Delegate::opening_navigation`):
    /// the click's gesture was checked when the window was made.
    pub(crate) fn trust_latest(&mut self) {
        self.gesture = self.latest.is_some();
    }

    /// Is the load in flight the one the engine asked for (the address bar, a reload)?
    pub(crate) fn engine_load(&self) -> bool {
        self.latest.is_some() && self.ours
    }

    /// A provisional (cross-document) navigation started: it is the latest (an unnamed one
    /// changes nothing).
    pub(crate) fn started(&mut self, nav: Option<N>) {
        // Whatever the policy decision said is for this navigation and no later one.
        let gesture = std::mem::take(&mut self.pending_gesture);
        if let Some(nav) = nav {
            // A new load: what the last crash ended is history (keeps `dead` bounded).
            self.dead.clear();
            // The engine's own if it is the one it asked for; any other is the page's.
            self.ours = self.ours && self.is_latest(&nav);
            self.latest = Some((nav, true));
            self.gesture = gesture;
        } else {
            // An unnamed start cannot be told from the load in flight: it earns nothing.
            self.gesture = false;
        }
    }

    /// The policy cancelled a main-frame navigation before it started provisionally (an address over
    /// 2 MiB): if the latest load is the engine's own and WebKit has not started it, that is the load
    /// the cancel is for (the engine's `loadRequest` is decided before it starts), and it is over:
    /// `true` says `LoadFinished` must go out, because WebKit reports nothing for a policy cancel.
    /// The navigation is remembered as ended (`dead`) so a later failure report of it ends nothing
    /// twice. Any other situation (nothing in flight, a load that started, a page's own navigation)
    /// is not this load's to end: `false`, nothing changed.
    pub(crate) fn cancelled_unstarted(&mut self) -> bool {
        if !self.ours {
            return false;
        }
        match self.latest.take() {
            Some((nav, false)) => {
                self.dead.push(nav);
                self.main = None;
                self.ours = false;
                true
            }
            other => {
                self.latest = other;
                false
            }
        }
    }

    fn is_latest(&self, nav: &N) -> bool {
        self.latest.as_ref().is_some_and(|(l, _)| l == nav)
    }

    /// A navigation ended (finished, or failed; `cancelled` for `NSURLErrorCancelled`). Is that
    /// the end of the load, so `LoadFinished` goes out?
    pub(crate) fn ended(&mut self, nav: Option<N>, cancelled: bool) -> bool {
        let over = self.ended_inner(nav, cancelled);
        if over {
            self.main = None;
        }
        over
    }

    fn ended_inner(&mut self, nav: Option<N>, cancelled: bool) -> bool {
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

    /// The main frame's response became a download: the load in flight is over now, and WebKit's
    /// later report of that navigation (a failed provisional load) sends nothing (`dead`). Is
    /// there a load to end?
    pub(crate) fn became_download(&mut self) -> bool {
        self.main = None;
        self.pending_gesture = false;
        match self.latest.take() {
            Some((nav, _)) => {
                self.dead.push(nav);
                true
            }
            None => false,
        }
    }

    /// The content process died: the load in flight is over.
    pub(crate) fn crashed(&mut self) {
        self.main = None;
        self.pending_gesture = false;
        if let Some((nav, _)) = self.latest.take() {
            self.dead.push(nav);
        }
    }

    /// A main-frame navigation to the server `key` (`server_key`) was allowed, or redirected
    /// there: it is the one in flight.
    pub(crate) fn main_target(&mut self, key: Option<String>) {
        self.main = key;
    }

    /// The main frame committed its page, or its load ended: no main-frame load is in flight.
    pub(crate) fn main_done(&mut self) {
        self.main = None;
    }

    /// May a bad certificate of the server `key` ask the person? Only when it is the server of
    /// the main-frame navigation in flight: a subresource, a frame or a fetch on another server
    /// (or after the page committed) just fails, as in Safari and Chrome. Otherwise any page
    /// could raise "Visit anyway" for any domain.
    pub(crate) fn asks_about(&self, key: &str) -> bool {
        self.main.as_deref() == Some(key)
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

/// `host:port` of a server, as certificate questions compare them: the host in lower case and
/// without brackets or a trailing dot, the port the scheme's default when there is none (443 for
/// `https`, 80 for `http`). `None` for a scheme with no default and no port.
pub(crate) fn server_key(scheme: &str, host: &str, port: Option<u16>) -> Option<String> {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let host = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
    let port = port.or(match scheme.to_ascii_lowercase().as_str() {
        "https" | "wss" => Some(443),
        "http" | "ws" => Some(80),
        _ => None,
    })?;
    (!host.is_empty()).then(|| format!("{host}:{port}"))
}

/// The server of `url` (`server_key`).
fn server_of(url: &SiteUrl) -> Option<String> {
    server_key(url.scheme(), url.host_str()?, url.port_or_known_default())
}

/// The delegate's state.
pub(crate) struct Ivars {
    /// `None` while the view is pending (`popup`).
    tab: Cell<Option<TabId>>,
    /// The view's surface: its dialogs are kept under it (`dialog::Desk`).
    surface: SurfaceId,
    /// Where the view's dialog handlers wait (`dialog`).
    desk: Weak<Desk>,
    /// The view went (`detach`): a handler that comes after is answered at once.
    gone: Cell<bool>,
    /// What a pending view reported, sent under its tab on adoption.
    held: RefCell<Vec<WebEvent>>,
    /// When the person last clicked or pressed a key on the page (`gesture`).
    ledger: Ledger,
    /// Tracked child `WKFrameInfo`s for `agent.snapshot` in test worlds (ADR-009 Slice 1b).
    agent_frames: RefCell<crate::agent_frames::AgentFrames>,
    /// The person's pick in the page's context menu, waiting for the window it opens
    /// (`context_menu`, `gesture::MenuChoice`).
    menu: MenuChoice,
    /// The changed items of the context menu last shown, and what WebKit had them do.
    menu_items: RefCell<Vec<context_menu::Entry>>,
    /// The engine's pending views and surfaces, for a window the page opens.
    popups: Weak<Popups>,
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
    /// A private tab's view (its own data store): its certificate bypasses are its own
    /// (`Desk::bypassed`).
    private: bool,
    /// Where a navigation that becomes a download goes (`download`).
    downloads: Weak<crate::download::Downloads>,
    /// A window a page opened (the view was pending when made).
    opened_by_page: bool,
    /// The view has committed a page.
    committed: Cell<bool>,
    /// When a window a page opened was made: the click that opened it vouches for the window's
    /// first navigation only, and for no later one (`opening_navigation`). Taken when that
    /// navigation starts or at the first commit; a window whose first page has not even started a second
    /// after (`GESTURE_WINDOW_MS`) never uses it.
    opener_gesture: Cell<Option<Instant>>,
    /// The page the view committed last (a download question names its site).
    page: RefCell<Option<SiteUrl>>,
    /// A reading view (`reader_view`): locked down, and silent about its page.
    reader: bool,
    /// What a reading view lets through (`Gate`).
    gate: RefCell<Gate>,
    /// The system's file window, for a page that asks for a file (`files`).
    files: Picker,
    /// What the engine told us to hide (`curtain`), and the sheet this view has on its controller.
    curtain: Weak<Curtain>,
    slot: RefCell<Slot>,
    /// Capture public-API network metadata (main-doc headers + Resource Timing) in test worlds.
    agent_diag: bool,
    /// Monotonic counter for main-document navigation responses in `agent_diag`.
    nav_diag_seq: Cell<u64>,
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

    impl Delegate {
        // SAFETY: an action method, `- (void)emblemMenuChosen:(id)sender`: the target of the
        // context-menu items `context_menu::apply` changed.
        #[unsafe(method(emblemMenuChosen:))]
        fn menu_chosen(&self, sender: Option<&AnyObject>) {
            wk::guard(|| self.run_menu_choice(sender));
        }
    }

    // SAFETY: NSObjectProtocol has no requirements beyond being an NSObject.
    unsafe impl NSObjectProtocol for Delegate {}

    // SAFETY: every method matches `WKNavigationDelegate`'s declaration (objc2-web-kit's).
    unsafe impl WKNavigationDelegate for Delegate {
        // SAFETY: `- webView:decidePolicyForNavigationAction:decisionHandler:`.
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn decide_policy(
            &self,
            web: &WKWebView,
            action: &WKNavigationAction,
            handler: &block2::DynBlock<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            // Copied first: whatever happens after, `Decide`'s drop answers WebKit once.
            let mut decide = Decide(Some(handler.copy()));
            wk::guard(|| {
                let policy = self.policy(web, action);
                decide.answer(policy);
            });
        }

        // SAFETY: `- webView:decidePolicyForNavigationResponse:decisionHandler:`.
        #[unsafe(method(webView:decidePolicyForNavigationResponse:decisionHandler:))]
        fn decide_response(
            &self,
            _web: &WKWebView,
            response: &WKNavigationResponse,
            handler: &block2::DynBlock<dyn Fn(WKNavigationResponsePolicy)>,
        ) {
            let mut decide = DecideResponse(Some(handler.copy()));
            wk::guard(|| {
                // SAFETY: property reads of a live navigation response on the main thread.
                let (main, can_show, answer) = unsafe {
                    (response.isForMainFrame(), response.canShowMIMEType(), response.response())
                };
                let http_resp = answer.downcast_ref::<NSHTTPURLResponse>();
                if main
                    && self.ivars().agent_diag
                    && let Some(http) = http_resp
                    && let Some(tab) = self.tab()
                {
                    let seq = self.ivars().nav_diag_seq.get().saturating_add(1);
                    self.ivars().nav_diag_seq.set(seq);
                    let entry = crate::agent_network::main_doc_entry(http, seq);
                    (self.ivars().events)(WebEvent::AgentNetwork {
                        tab,
                        entry: Box::new(entry),
                    });
                }
                let disposition = http_resp
                    .and_then(|h| h.valueForHTTPHeaderField(&NSString::from_str("Content-Disposition")))
                    // Its type is at its start: a prefix is enough to tell an attachment.
                    .map(|d| crate::text::text_prefix(&d, crate::text::MAX_DISPOSITION_UNITS));
                let attachment = crate::download::is_attachment(disposition.as_deref());
                let policy = if self.ivars().reader {
                    // A reading view shows its one page and downloads nothing.
                    if main {
                        WKNavigationResponsePolicy::Allow
                    } else {
                        WKNavigationResponsePolicy::Cancel
                    }
                } else if response_is_download(main, can_show, attachment) {
                    WKNavigationResponsePolicy::Download
                } else {
                    WKNavigationResponsePolicy::Allow
                };
                decide.answer(policy);
            });
        }

        // SAFETY: `- webView:navigationAction:didBecomeDownload:`.
        #[unsafe(method(webView:navigationAction:didBecomeDownload:))]
        fn action_became_download(
            &self,
            _web: &WKWebView,
            _action: &WKNavigationAction,
            download: &WKDownload,
        ) {
            // A click on `<a download>`: the page's own load (if one is in flight) goes on. It is
            // the person's only with a gesture on the page just before, and one gesture vouches
            // for one download: a script that clicks 200 links inside the window gets one file,
            // and the others ask (`Ledger::take_download`).
            wk::guard(|| {
                let trusted = self.ivars().ledger.take_download(Instant::now());
                self.adopt_download(download, trusted);
            });
        }

        // SAFETY: `- webView:navigationResponse:didBecomeDownload:`.
        #[unsafe(method(webView:navigationResponse:didBecomeDownload:))]
        fn response_became_download(
            &self,
            web: &WKWebView,
            _response: &WKNavigationResponse,
            download: &WKDownload,
        ) {
            wk::guard(|| {
                // The navigation that was heading elsewhere is a download: the page is still the
                // one the view was on, with its own sheet.
                self.curtain_settle(web);
                // The person's own: a load the engine started (the address bar, a reload), or one
                // after a gesture on the page: for a window a click opened, its first navigation
                // (`opening_navigation`). A later script navigation of that window is not.
                let engine = self
                    .ivars()
                    .loads
                    .try_borrow()
                    .is_ok_and(|loads| loads.engine_load());
                let trusted = engine
                    || self
                        .ivars()
                        .loads
                        .try_borrow()
                        .is_ok_and(|loads| loads.gesture_load());
                self.adopt_download(download, trusted);
                // The main frame's load became the download: it ends here, once (`Loads`).
                let ended = self
                    .ivars()
                    .loads
                    .try_borrow_mut()
                    .is_ok_and(|mut loads| loads.became_download());
                if ended {
                    self.load_over();
                }
                // A window opened only for a download leaves no blank tab behind: its page asks
                // to close (held until the engine adopts it; the engine closes a tab a page
                // opened). Not while the download asks: closing the tab would answer it.
                if trusted && self.first_of_popup() {
                    self.send(WebEvent::CloseRequested {
                        tab: self.tab_or_held(),
                    });
                }
            });
        }

        // SAFETY: `- webView:didStartProvisionalNavigation:`.
        #[unsafe(method(webView:didStartProvisionalNavigation:))]
        fn did_start(&self, _web: &WKWebView, nav: Option<&WKNavigation>) {
            wk::guard(|| {
                if let Ok(mut loads) = self.ivars().loads.try_borrow_mut() {
                    let nav = Nav::of(nav);
                    let named = nav.is_some();
                    loads.started(nav);
                    // The first navigation of a window a click opened has that click's word.
                    if named && self.opening_navigation() {
                        loads.trust_latest();
                    }
                }
            });
        }

        // SAFETY: `- webView:didCommitNavigation:`.
        #[unsafe(method(webView:didCommitNavigation:))]
        fn did_commit(&self, web: &WKWebView, _nav: Option<&WKNavigation>) {
            wk::guard(|| {
                // The sheet of the page that is there now (the policy decision put it on before
                // the page existed; this is the check, and the one for a load that had no policy
                // decision of ours, a restored page).
                self.curtain_settle(web);
                // A new page: what the page before waited on is answered with a cancel, and no
                // main-frame load is in flight any more.
                self.answer_dialogs();
                self.clear_agent_frames();
                if let Ok(mut loads) = self.ivars().loads.try_borrow_mut() {
                    loads.main_done();
                }
                self.ivars().crashed.set(false);
                self.ivars().committed.set(true);
                // A window's blank first page is its opening navigation: the click's word is spent.
                self.ivars().opener_gesture.take();
                // SAFETY: a property read of a live view on the main thread.
                let nsurl = unsafe { web.URL() };
                let url = nsurl.as_ref().and_then(|u| u.absoluteString());
                // An address over 2 MiB is refused in the policy decision, before the page loads
                // (`policy`); one that commits anyway is a backstop: the load is stopped and the
                // page is reported as its site (not the address it came with, which is never copied),
                // so the tab, the field and the page agree and nothing is spoofed.
                let url = match url.map(|u| crate::text::read_url(&u)) {
                    Some(crate::text::UrlRead::Url(url)) => Some(url),
                    Some(crate::text::UrlRead::TooLong(units)) => {
                        crate::text::refuse_url("a page committed", units);
                        // SAFETY: `stopLoading` on a live view on the main thread.
                        unsafe { web.stopLoading() };
                        nsurl.as_deref().and_then(site_of_url)
                    }
                    Some(crate::text::UrlRead::Unusable) | None => None,
                };
                if let Ok(mut page) = self.ivars().page.try_borrow_mut() {
                    page.clone_from(&url);
                }
                if self.ivars().reader {
                    // Its page is committed: nothing else gets in, whether or not WebKit asked
                    // about the first load. And the page's address is the source's: not reported.
                    if let Ok(mut gate) = self.ivars().gate.try_borrow_mut() {
                        gate.spent();
                    }
                    return;
                }
                if let Some(url) = url {
                    self.send(WebEvent::Committed {
                        tab: self.tab_or_held(),
                        url,
                    });
                    // The engine takes the last page's capture as over. WebKit is slow to say that
                    // one ended (up to 3 s), and says nothing when this page starts its own before
                    // that: so it is told what WebKit says now, and the end when it comes.
                    let what = live_work::in_use(web);
                    if what.any() {
                        self.in_use(what);
                    }
                }
                self.title_of(web);
            });
        }

        // SAFETY: `- webView:didFinishNavigation:`.
        #[unsafe(method(webView:didFinishNavigation:))]
        fn did_finish(&self, web: &WKWebView, nav: Option<&WKNavigation>) {
            wk::guard(|| {
                self.curtain_settle(web);
                self.title_of(web);
                self.ended(nav, false);
                if let (true, Some(tab)) = (self.ivars().icons, self.tab()) {
                    let world = eval::isolated_world(self.mtm());
                    collect::icon_links(web, &world, tab, self.ivars().events.clone());
                }
                if let (true, Some(tab)) = (self.ivars().agent_diag, self.tab()) {
                    let world = eval::isolated_world(self.mtm());
                    crate::agent_network::collect_resource_timing(
                        web,
                        &world,
                        tab,
                        self.ivars().events.clone(),
                    );
                }
            });
        }

        // SAFETY: `- webView:didFailProvisionalNavigation:withError:`.
        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        fn did_fail_provisional(&self, web: &WKWebView, nav: Option<&WKNavigation>, error: &NSError) {
            wk::guard(|| {
                // The navigation never became a page: the view is still on the one it had, with
                // its sheet (the policy decision may have put the destination's on).
                self.curtain_settle(web);
                // Why, as one of the fixed reasons (never WebKit's text): the engine tells the
                // person. A reading view's own load is not the tab's page.
                let failed = if self.ivars().reader {
                    None
                } else {
                    load_failure(error_domain(error), error.code())
                        .map(|why| (failing_url(error), why))
                };
                self.ended_failing(nav, is_cancelled(error), failed);
            });
        }

        // SAFETY: `- webView:didReceiveServerRedirectForProvisionalNavigation:`.
        #[unsafe(method(webView:didReceiveServerRedirectForProvisionalNavigation:))]
        fn did_redirect(&self, web: &WKWebView, _nav: Option<&WKNavigation>) {
            wk::guard(|| {
                // The main frame's load goes to another server now: that is the one a
                // certificate question may be about.
                // SAFETY: a property read of a live view on the main thread.
                let url = unsafe { web.URL() }.and_then(|u| u.absoluteString());
                // An address over 2 MiB is read by no one: the policy decision that follows this
                // redirect cancels it.
                let server = url
                    .and_then(|u| crate::text::url_text(&u).ok())
                    .and_then(|u| SiteUrl::parse(&u).ok())
                    .as_ref()
                    .and_then(server_of);
                if let Ok(mut loads) = self.ivars().loads.try_borrow_mut() {
                    loads.main_target(server);
                }
            });
        }

        // SAFETY: `- webView:didFailNavigation:withError:`.
        #[unsafe(method(webView:didFailNavigation:withError:))]
        fn did_fail(&self, web: &WKWebView, nav: Option<&WKNavigation>, error: &NSError) {
            wk::guard(|| {
                self.curtain_settle(web);
                self.ended(nav, is_cancelled(error));
            });
        }

        // SAFETY: `- webView:didReceiveAuthenticationChallenge:completionHandler:`.
        #[unsafe(method(webView:didReceiveAuthenticationChallenge:completionHandler:))]
        fn auth_challenge(
            &self,
            _web: &WKWebView,
            challenge: &NSURLAuthenticationChallenge,
            done: &block2::DynBlock<
                dyn Fn(NSURLSessionAuthChallengeDisposition, *mut NSURLCredential),
            >,
        ) {
            // Copied first: whatever happens after, the `Once` answers WebKit once (with default
            // handling while it has no challenge to read).
            let mut once = Once::new(Handler::Auth {
                done: done.copy(),
                challenge: None,
            });
            wk::guard(|| {
                // WebKit hands over a proxy (`WKNSURLAuthenticationChallenge`, an `NSProxy`);
                // everything is read from the challenge it stands for.
                match dialog::unwrap_challenge(challenge) {
                    Some(real) => {
                        once.set_challenge(real.clone());
                        self.challenge(&real, once);
                    }
                    None => once.finish(NSURLSessionAuthChallengeDisposition::PerformDefaultHandling),
                }
            });
        }

        // SAFETY: `- webViewWebContentProcessDidTerminate:`.
        #[unsafe(method(webViewWebContentProcessDidTerminate:))]
        fn did_terminate(&self, _web: &WKWebView) {
            wk::guard(|| {
                // The page that waited on them is gone.
                self.answer_dialogs();
                self.clear_agent_frames();
                self.ivars().crashed.set(true);
                if let Ok(mut loads) = self.ivars().loads.try_borrow_mut() {
                    loads.crashed();
                }
                self.uncover();
                // The windows its page opened and no tab has yet go with it.
                if let (Some(tab), Some(popups)) = (self.tab(), self.ivars().popups.upgrade()) {
                    popups.drop_of(tab);
                }
                self.send(WebEvent::ContentCrashed {
                    tab: self.tab_or_held(),
                });
            });
        }
    }

    // SAFETY: every method matches `WKUIDelegate`'s declaration (objc2-web-kit's).
    unsafe impl WKUIDelegate for Delegate {
        // SAFETY: `- webView:requestMediaCapturePermissionForOrigin:initiatedByFrame:type:
        // decisionHandler:` as objc2-web-kit declares it (the shipping extended encoding,
        // `@?<v@?q>` for the block, agrees on macOS 27.2 build 26B123). The handler is held and
        // the engine asked (`DialogKind::Permission`, #80; module docs): it refuses at once while
        // `flags.site_permissions` is off (R6), grants an allowed site at once, else asks the
        // person. WebKit asks it after macOS's own camera/microphone question.
        #[unsafe(method(webView:requestMediaCapturePermissionForOrigin:initiatedByFrame:type:decisionHandler:))]
        fn media_capture(
            &self,
            _web: &WKWebView,
            origin: &WKSecurityOrigin,
            _frame: &WKFrameInfo,
            kind: WKMediaCaptureType,
            decide: &block2::DynBlock<dyn Fn(WKPermissionDecision)>,
        ) {
            // Held first, so whatever goes wrong below the drop still answers it (a denial).
            let once = Once::new(Handler::Permission(decide.copy()));
            wk::guard(|| {
                let what = if kind == WKMediaCaptureType::Camera {
                    Capture::Camera
                } else if kind == WKMediaCaptureType::Microphone {
                    Capture::Microphone
                } else {
                    Capture::CameraAndMicrophone
                };
                // No host (an opaque origin): `ask` answers with a cancel, a denial.
                self.ask(
                    once,
                    DialogKind::Permission { what },
                    security_origin(origin),
                    None,
                );
            });
        }

        // SAFETY: `- webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:`;
        // the view is returned autoreleased (method family none), made with `configuration`, as
        // WebKit requires.
        #[unsafe(method_id(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
        fn create_web_view(
            &self,
            web: &WKWebView,
            configuration: &WKWebViewConfiguration,
            action: &WKNavigationAction,
            _features: &WKWindowFeatures,
        ) -> Option<Retained<WKWebView>> {
            wk::guard(|| self.open_window(web, configuration, action))
        }

        // SAFETY: `- webViewDidClose:`.
        #[unsafe(method(webViewDidClose:))]
        fn did_close(&self, web: &WKWebView) {
            wk::guard(|| match self.tab() {
                Some(tab) => {
                    self.send(WebEvent::CloseRequested { tab });
                }
                None => {
                    if let Some(popups) = self.ivars().popups.upgrade() {
                        popups.close_by_page(web);
                    }
                }
            });
        }

        // SAFETY: `- webView:runOpenPanelWithParameters:initiatedByFrame:completionHandler:` as
        // objc2-web-kit declares it. The handler is copied first, into an `Answer` that calls it
        // exactly once whatever goes wrong below.
        #[unsafe(method(webView:runOpenPanelWithParameters:initiatedByFrame:completionHandler:))]
        fn open_panel(
            &self,
            web: &WKWebView,
            parameters: &WKOpenPanelParameters,
            _frame: &WKFrameInfo,
            done: &block2::DynBlock<dyn Fn(*mut NSArray<NSURL>)>,
        ) {
            let answer = FilesAnswer::new(done.copy());
            wk::guard(|| {
                // SAFETY: property reads of WebKit's live parameters on the main thread.
                let wanted = unsafe {
                    Wanted {
                        several: parameters.allowsMultipleSelection(),
                        folders: parameters.allowsDirectories(),
                    }
                };
                self.ivars().files.ask(web, wanted, answer);
            });
        }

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
            // answers WebKit (`dialog::Once`), so it is called exactly once.
            let once = Once::new(Handler::Alert(done.copy()));
            wk::guard(|| {
                let kind = DialogKind::Alert {
                    message: crate::text::text_clip(message, dialogs::MAX_TEXT),
                };
                self.ask(once, kind, origin_of(web, frame), None);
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
            let once = Once::new(Handler::Confirm(done.copy()));
            wk::guard(|| {
                let kind = DialogKind::Confirm {
                    message: crate::text::text_clip(message, dialogs::MAX_TEXT),
                };
                self.ask(once, kind, origin_of(web, frame), None);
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
            // Copied first, with its default text filled in under the guard.
            let mut once = Once::new(Handler::Prompt {
                done: done.copy(),
                default: String::new(),
            });
            wk::guard(|| {
                // A default longer than any answer that is taken is dropped, not cut: OK gives
                // the default as it is, or nothing.
                let default = default_text
                    .and_then(|d| crate::text::text_of(d, dialogs::MAX_ANSWER))
                    .unwrap_or_default();
                once.set_default(default.clone());
                let kind = DialogKind::Prompt {
                    message: crate::text::text_clip(prompt, dialogs::MAX_TEXT),
                    default,
                };
                self.ask(once, kind, origin_of(web, frame), None);
            });
        }
    }

    impl Delegate {
        // The location (R6, module docs): no, at once. WebKit's own macOS default without any
        // location method is no too; this makes it explicit. The origin and the frame are not read.
        // SAFETY: matches `- webView:requestGeolocationPermissionForOrigin:initiatedByFrame:
        // decisionHandler:` (public on this macOS, not yet in objc2-web-kit 0.3.2): the block takes a
        // `WKPermissionDecision` (extended encoding `@?<v@?q>`, read on macOS 27.2 build 26B123,
        // WebKit 22625.2.8.11.9 with an ObjC probe of the protocol).
        #[unsafe(method(webView:requestGeolocationPermissionForOrigin:initiatedByFrame:decisionHandler:))]
        fn location(
            &self,
            _web: &WKWebView,
            _origin: &AnyObject,
            _frame: &AnyObject,
            decide: &block2::DynBlock<dyn Fn(WKPermissionDecision)>,
        ) {
            wk::guard(|| decide.call((PERMISSION,)));
        }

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

        // SPI (spi.rs): WebKit's `WKUIDelegatePrivate` calls it when the view's inspector is
        // about to close, however it closes (our toggle, its window's close button, the page's
        // view going). Developer extras go off with it, so "Inspect Element" leaves the page's
        // menu until `page.inspect` turns them on again (R6; P3e F1, PT-4).
        // SAFETY: matches `- _webView:willCloseLocalInspector:` as WebKit's private
        // `WKUIDelegatePrivate` declares it (two objects, no answer); main thread.
        #[unsafe(method(_webView:willCloseLocalInspector:))]
        fn will_close_inspector(&self, web: &WKWebView, _inspector: &AnyObject) {
            wk::guard(|| {
                crate::spi::developer_extras(web, false);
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
                let Some(web) = object.and_then(|o| o.downcast_ref::<WKWebView>()) else {
                    return;
                };
                let key = key_path.map(NSString::to_string).unwrap_or_default();
                if key == TITLE {
                    self.title_of(web);
                } else if key == live_work::SOUND {
                    self.send(WebEvent::Sound {
                        tab: self.tab_or_held(),
                        playing: crate::spi::plays_sound(web),
                    });
                } else if live_work::is_capture(&key) {
                    self.in_use(live_work::in_use(web));
                }
            });
        }
    }
);

impl Delegate {
    /// The delegate of `tab`'s view (`None`: a pending one), `private` for a private tab's (no
    /// icon-link collector after its loads, R4, and bypasses of its own; was `icons`, off
    /// for a private tab), `reader` for a reading view's (see the module docs).
    pub(crate) fn new(
        mtm: MainThreadMarker,
        tab: Option<TabId>,
        surface: SurfaceId,
        private: bool,
        reader: bool,
        links: crate::view::Links,
    ) -> Retained<Self> {
        let crate::view::Links {
            events,
            popups,
            desk,
            downloads,
            curtain,
            agent_diag,
        } = links;
        let this = Self::alloc(mtm).set_ivars(Ivars {
            tab: Cell::new(tab),
            surface,
            desk,
            gone: Cell::new(false),
            held: RefCell::new(Vec::new()),
            ledger: Ledger::default(),
            agent_frames: RefCell::new(crate::agent_frames::AgentFrames::default()),
            menu: MenuChoice::default(),
            menu_items: RefCell::new(Vec::new()),
            popups,
            events,
            loads: RefCell::new(Loads::default()),
            title: RefCell::new(None),
            cover: RefCell::new(None),
            crashed: Cell::new(false),
            icons: !private && !reader,
            private,
            downloads,
            opened_by_page: tab.is_none(),
            committed: Cell::new(false),
            opener_gesture: Cell::new(tab.is_none().then(Instant::now)),
            page: RefCell::new(None),
            reader,
            gate: RefCell::new(Gate::expecting_first()),
            files: Picker::default(),
            curtain,
            slot: RefCell::new(Slot::default()),
            agent_diag: agent_diag && !private && !reader,
            nav_diag_seq: Cell::new(0),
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
            for key in self.watched() {
                web.addObserver_forKeyPath_options_context(
                    self,
                    &NSString::from_str(key),
                    NSKeyValueObservingOptions::empty(),
                    std::ptr::null_mut(),
                );
            }
        }
    }

    /// The properties observed for `live_work`: none on a reading view, whose page has no scripts.
    fn watched(&self) -> impl Iterator<Item = &'static str> {
        let page = !self.ivars().reader;
        live_work::watched().filter(move |_| page)
    }

    fn in_use(&self, what: InUse) {
        self.send(WebEvent::InUse {
            tab: self.tab_or_held(),
            what,
        });
    }

    /// Undoes `attach`: no more callbacks from `web`, and every dialog its page waits on is
    /// answered with a cancel (the view is going).
    pub(crate) fn detach(&self, web: &WKWebView) {
        self.ivars().gone.set(true);
        self.answer_dialogs();
        // Its sheet comes off the controller (a window's is its opener's too).
        if let Ok(mut slot) = self.ivars().slot.try_borrow_mut() {
            slot.clear(web);
        }
        // SAFETY: `attach` added exactly this observer for these key paths, once each; the setters
        // take nil.
        unsafe {
            for key in self.watched() {
                web.removeObserver_forKeyPath(self, &NSString::from_str(key));
            }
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
        self.ended_failing(nav, cancelled, None);
    }

    /// `ended`, for a navigation that failed for `failed` (the address, when it could be read,
    /// and why): when it is the end of the load (not an older navigation a newer one replaced,
    /// not one a crash or a download already ended), `LoadFailed` goes out before `LoadFinished`.
    fn ended_failing(
        &self,
        nav: Option<&WKNavigation>,
        cancelled: bool,
        failed: Option<(Option<SiteUrl>, LoadFailure)>,
    ) {
        let done = self
            .ivars()
            .loads
            .try_borrow_mut()
            .is_ok_and(|mut loads| loads.ended(Nav::of(nav), cancelled));
        if done {
            if let Some((url, why)) = failed {
                self.send(WebEvent::LoadFailed {
                    tab: self.tab_or_held(),
                    url,
                    why,
                });
            }
            self.load_over();
        }
    }

    /// The engine stopped the view (`Effect::StopLoading`): a load it asked for that WebKit had not
    /// started yet gets no report from WebKit at all (measured, macOS 27.2), so it is over now:
    /// `LoadFinished`, once (`Loads::cancelled_unstarted`, as for a policy cancel). A load that
    /// started ends with WebKit's own cancel (`ended`).
    pub(crate) fn stopped(&self) {
        let over = self
            .ivars()
            .loads
            .try_borrow_mut()
            .is_ok_and(|mut loads| loads.cancelled_unstarted());
        if over {
            self.load_over();
        }
    }

    /// The load is over: the restore cover goes and `LoadFinished` goes out. Every
    /// `LoadFinished` of a view is sent here, so none can leave the cover up.
    pub(crate) fn load_over(&self) {
        self.uncover();
        self.send(WebEvent::LoadFinished {
            tab: self.tab_or_held(),
        });
    }

    /// Sends `Title` if the view's title is not the one sent last.
    fn title_of(&self, web: &WKWebView) {
        // A crash clears the title, and a reading view's is the article's, which the engine set.
        if self.ivars().crashed.get() || self.ivars().reader {
            return;
        }
        // SAFETY: a property read of a live view on the main thread.
        let title = unsafe { web.title() }
            .map(|t| crate::text::text_clip(&t, crate::text::MAX_TITLE_CHARS))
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
                tab: self.tab_or_held(),
                title,
            });
        }
    }

    /// Sends `event`, or holds it while the view is pending. `false` when it was dropped (a
    /// pending view's held events are full).
    pub(crate) fn send(&self, event: WebEvent) -> bool {
        if self.tab().is_none() {
            return self
                .ivars()
                .held
                .try_borrow_mut()
                .is_ok_and(|mut held| hold(&mut held, event));
        }
        // The app's sink only queues it (see `EventSink`).
        (self.ivars().events)(event);
        true
    }

    /// Keeps `once` (a page's dialog, a sign-in, a certificate question, `kind`, asked by
    /// `origin`) and tells the engine (`WebEvent::Dialog`). It is answered with a cancel at once
    /// when the view is going or the event cannot be sent; `cert` joins it to a certificate
    /// question about the same server (`Desk::hold`).
    fn ask(
        &self,
        once: Once,
        kind: DialogKind,
        origin: Option<SiteUrl>,
        cert: Option<(String, Option<(bool, String)>)>,
    ) {
        let Some(desk) = self.ivars().desk.upgrade() else {
            return; // `once` answers on drop
        };
        // No site to name (an opaque sub-frame), or the view is going: a cancel now.
        let Some(origin) = origin.filter(|_| !self.ivars().gone.get()) else {
            desk.cancel(once);
            return;
        };
        let Some(id) = desk.hold(self.ivars().surface, once, cert) else {
            return;
        };
        let sent = self.send(WebEvent::Dialog {
            tab: self.tab_or_held(),
            id,
            kind,
            origin,
        });
        if !sent {
            desk.answer(id, &emblem_domain::DialogAnswer::Cancel);
        }
    }

    /// An agent is about to do `action` in the page: a file it asks for now is the agent's wish.
    pub(crate) fn agent_acts(&self, action: AgentAction) {
        self.ivars().files.agent_acts(action);
    }

    /// Answers every dialog of this view with a cancel (`Desk::answer_all_of`), its file window too.
    fn answer_dialogs(&self) {
        self.ivars().files.close();
        if let Some(desk) = self.ivars().desk.upgrade() {
            desk.answer_all_of(self.ivars().surface);
        }
    }

    /// An authentication challenge (see the module docs): a sign-in asks; a server trust is let
    /// through, handled by default, or asks; anything else is handled by default.
    fn challenge(&self, challenge: &NSURLAuthenticationChallenge, mut once: Once) {
        let space = challenge.protectionSpace();
        let method = space.authenticationMethod();
        let host = space.host().to_string();
        let port = u16::try_from(space.port()).ok().filter(|p| *p != 0);
        let scheme = space
            .protocol()
            .map(|p| p.to_string().to_ascii_lowercase())
            .filter(|p| p == "http" || p == "https")
            .unwrap_or_else(|| "https".to_owned());
        let origin = origin_for(&scheme, &host, port);
        // SAFETY: reading immutable framework constants.
        let (basic, digest) = unsafe {
            (
                NSURLAuthenticationMethodHTTPBasic,
                NSURLAuthenticationMethodHTTPDigest,
            )
        };
        if *method == *basic || *method == *digest {
            // An image of a reading view that wants a sign-in is left out, not asked about.
            if self.ivars().reader {
                return once
                    .finish(NSURLSessionAuthChallengeDisposition::CancelAuthenticationChallenge);
            }
            let realm = space
                .realm()
                .map(|r| crate::text::text_clip(&r, dialogs::MAX_TEXT))
                .unwrap_or_default();
            let kind = DialogKind::BasicAuth {
                realm,
                host: host.clone(),
            };
            return self.ask(once, kind, origin, None);
        }
        if !dialog::is_server_trust(challenge) {
            return once.finish(NSURLSessionAuthChallengeDisposition::PerformDefaultHandling);
        }
        let Some(trust) = dialog::server_trust(challenge) else {
            return once.finish(NSURLSessionAuthChallengeDisposition::PerformDefaultHandling);
        };
        let private = self.ivars().private;
        let site = dialog::site_of_host(&host).map(|s| (private, s));
        let bypassed = site.as_ref().is_some_and(|(private, s)| {
            self.ivars()
                .desk
                .upgrade()
                .is_some_and(|desk| desk.bypassed(*private, s))
        });
        if cert_excused(&host) || bypassed {
            return once.trust_server();
        }
        let Some(key) = server_key(&scheme, &host, port) else {
            return once
                .finish(NSURLSessionAuthChallengeDisposition::CancelAuthenticationChallenge);
        };
        // The system's verdict, without blocking: a trusted server is handled by default; an
        // untrusted one asks only when it is the main frame's (`Loads::asks_about`), else it is
        // refused without a word. The block keeps this delegate (and the challenge, in `once`).
        let me = self.retain();
        dialog::evaluate_trust(trust, move |trusted, error| {
            let mut once = once;
            if trusted {
                return once.finish(NSURLSessionAuthChallengeDisposition::PerformDefaultHandling);
            }
            let main = me
                .ivars()
                .loads
                .try_borrow()
                .is_ok_and(|loads| loads.asks_about(&key));
            if !main {
                return once
                    .finish(NSURLSessionAuthChallengeDisposition::CancelAuthenticationChallenge);
            }
            let kind = DialogKind::CertError {
                summary: dialog::cert_summary(error),
            };
            me.ask(once, kind, origin, Some((key, site)));
        });
    }

    /// The view's tab; `None` while it is pending.
    pub(crate) fn tab(&self) -> Option<TabId> {
        self.ivars().tab.get()
    }

    /// A private tab's view (P4: the forms handler hears nothing from one, `forms::admits`).
    pub(crate) fn is_private(&self) -> bool {
        self.ivars().private
    }

    /// A reading view (P4: the forms handler hears nothing from one).
    pub(crate) fn is_reader(&self) -> bool {
        self.ivars().reader
    }

    /// The page the view committed last (`didCommit`): the document that is in the view now,
    /// whatever navigation has started since (P4: during a provisional load `WKWebView.URL` is
    /// the address the view is going to, while the old document is still there and can post).
    pub(crate) fn committed_page(&self) -> Option<SiteUrl> {
        self.ivars().page.try_borrow().ok().and_then(|p| p.clone())
    }

    /// The tab to name in an event: the view's, or a placeholder for a held one.
    fn tab_or_held(&self) -> TabId {
        self.tab().unwrap_or(NO_TAB)
    }

    // ---- the Curtain (`curtain`) ---------------------------------------------------------------

    /// The view's page is on `host` (`None`: a page the Curtain keeps nothing for) or is going to
    /// be: its controller gets the sheet for it. A reading view has none.
    pub(crate) fn curtain_arm(&self, web: &WKWebView, host: Option<&str>) {
        if self.ivars().reader {
            return;
        }
        let Some(curtain) = self.ivars().curtain.upgrade() else {
            return;
        };
        let tab = self.tab();
        if let Ok(mut slot) = self.ivars().slot.try_borrow_mut() {
            slot.arm(self.mtm(), web, &curtain, tab, host);
        }
    }

    /// The view is on the page it shows now: the sheet for that page's host (the committed URL's).
    pub(crate) fn curtain_settle(&self, web: &WKWebView) {
        // SAFETY: a property read of a live view on the main thread.
        let url = unsafe { web.URL() }.and_then(|u| u.absoluteString());
        // An address over 2 MiB (a page's `pushState` can make one) is not copied: no host.
        let host = url.and_then(|u| curtain::host_of_nsstring(&u));
        self.curtain_arm(web, host.as_deref());
    }

    /// The sheet for the host the view is on, made again (the engine changed what to hide).
    pub(crate) fn curtain_refresh(&self, web: &WKWebView) {
        let host = self.curtain_host();
        self.curtain_arm(web, host.as_deref());
    }

    /// The host the view's page is on, or is going to be on.
    pub(crate) fn curtain_host(&self) -> Option<String> {
        self.ivars()
            .slot
            .try_borrow()
            .ok()
            .and_then(|slot| slot.host().map(str::to_owned))
    }

    /// Does the view have a sheet on its controller now? For tests.
    pub(crate) fn curtain_has_sheet(&self) -> bool {
        self.ivars()
            .slot
            .try_borrow()
            .is_ok_and(|slot| slot.has_sheet())
    }

    /// The picker's answer (`curtain::read_answer`): the event for the engine. A view that is not a
    /// tab's (a pending window) has no pick. An answer that names no pick is dropped.
    pub(crate) fn picked(
        &self,
        answer: Result<(emblem_primitives::ReplyId, Answer), Option<emblem_primitives::ReplyId>>,
    ) {
        let Some(tab) = self.tab() else {
            return;
        };
        let event = match answer {
            Ok((token, Answer::Picked { selector, label })) => WebEvent::Picked {
                tab,
                token,
                selector,
                label,
            },
            Ok((token, Answer::Cancelled)) => WebEvent::PickEnded {
                tab,
                token,
                why: emblem_engine::PickEnd::Cancelled,
            },
            Ok((token, Answer::NoSelector)) => WebEvent::PickEnded {
                tab,
                token,
                why: emblem_engine::PickEnd::NoSelector,
            },
            Err(Some(token)) => WebEvent::PickEnded {
                tab,
                token,
                why: emblem_engine::PickEnd::Failed,
            },
            Err(None) => return,
        };
        self.send(event);
    }

    /// The video this view's page floated left picture in picture (`pip::read_message`): the
    /// event for the engine. A view that is not a tab's (a pending window) floats nothing.
    pub(crate) fn pip_changed(&self, active: bool) {
        if let Some(tab) = self.tab() {
            self.send(WebEvent::PipChanged { tab, active });
        }
    }

    /// The pending view became `tab`'s: what it held goes out under `tab`, in order.
    pub(crate) fn adopt(&self, tab: TabId) {
        self.ivars().tab.set(Some(tab));
        let held = self
            .ivars()
            .held
            .try_borrow_mut()
            .map(|mut h| std::mem::take(&mut *h))
            .unwrap_or_default();
        for e in held {
            self.send(retarget(e, tab));
        }
    }

    /// `download` is ours now (`download::Downloads::adopt`), under this view's tab (held while
    /// the view is pending); `trusted`: the person asked for it, no question.
    fn adopt_download(&self, download: &WKDownload, trusted: bool) {
        let Some(downloads) = self.ivars().downloads.upgrade() else {
            return;
        };
        // The page that asks is the one the view shows (its last commit), not where the
        // navigation that became the download was going.
        let page = self
            .ivars()
            .page
            .try_borrow()
            .ok()
            .and_then(|p| p.clone())
            .filter(|u| u.host_str().is_some());
        downloads.adopt(
            download,
            crate::download::Source {
                tab: self.tab(),
                surface: self.ivars().surface,
                trusted,
                private: self.ivars().private,
                page,
            },
        );
    }

    /// Is this a window a page opened (with a gesture: only those get a view) that has not shown
    /// a page yet? A trusted download there is all the window was for.
    fn first_of_popup(&self) -> bool {
        self.ivars().opened_by_page && !self.ivars().committed.get()
    }

    /// Is the main-frame navigation that just started the first of a window a page opened, soon
    /// enough after the click that opened it (the opener's gesture was checked when the window
    /// was made, `open_window`)? It is spent here: no later navigation of the window (a script's
    /// `w.location = …` after a blank, failed or still loading first page) has it.
    fn opening_navigation(&self) -> bool {
        self.ivars()
            .opener_gesture
            .take()
            .is_some_and(|made| made.elapsed() <= Duration::from_millis(GESTURE_WINDOW_MS))
    }

    /// The person clicked or pressed a key on the page now (`gesture`, or `GestureForTest`).
    pub(crate) fn mark_gesture(&self) {
        self.ivars().ledger.mark(Instant::now());
    }

    /// Registers a child `WKFrameInfo` for `agent.snapshot` (ADR-009 1b).
    pub(crate) fn register_agent_frame(&self, frame: Retained<WKFrameInfo>) {
        if let Ok(mut frames) = self.ivars().agent_frames.try_borrow_mut() {
            frames.register(frame);
        }
    }

    /// Clears tracked child `WKFrameInfo`s on main-frame navigation.
    pub(crate) fn clear_agent_frames(&self) {
        if let Ok(mut frames) = self.ivars().agent_frames.try_borrow_mut() {
            frames.clear();
        }
    }

    /// Returns all tracked `(frame_id, WKFrameInfo)` pairs for this view.
    pub(crate) fn agent_frames_list(&self) -> Vec<(String, Retained<WKFrameInfo>)> {
        self.ivars()
            .agent_frames
            .try_borrow()
            .map(|f| f.list())
            .unwrap_or_default()
    }

    /// Looks up one tracked child `WKFrameInfo` by id (`"f1"`, …).
    pub(crate) fn agent_frame(&self, frame_id: &str) -> Option<Retained<WKFrameInfo>> {
        self.ivars()
            .agent_frames
            .try_borrow()
            .ok()
            .and_then(|f| f.get(frame_id))
    }

    /// Was there a gesture on the page within `popups::GESTURE_WINDOW_MS`? If so it is spent
    /// (`Ledger::take`): call it only for the event that uses it.
    fn take_gesture(&self) -> bool {
        self.ivars().ledger.take(Instant::now())
    }

    /// `createWebView…`: a window the page opened (see the module docs), or the one WebKit asks
    /// for after the person picked "Open … in New Tab" or "Download …" in the context menu
    /// (`context_menu`). What it becomes is `gesture::window_plan`'s: a menu pick is a background
    /// tab (nil for WebKit, `Opened {surface: None, gesture: true}`) or a download; a window
    /// opened with a gesture, or from a site on the allow list, while the opener has room for one
    /// more (`Popups::has_room`), gets a view, pending, so the page's `window.open` returns a live
    /// window; any other gets nil and `Opened {surface: None}`. A URL for another app
    /// (`window.open('mailto:…')`) gets nil and `ExternalScheme`.
    fn open_window(
        &self,
        web: &WKWebView,
        configuration: &WKWebViewConfiguration,
        action: &WKNavigationAction,
    ) -> Option<Retained<WKWebView>> {
        // A reading view opens no window; a pending view has no tab to be the opener.
        if self.ivars().reader {
            return None;
        }
        let opener = self.tab()?;
        let popups = self.ivars().popups.upgrade()?;
        // Taken first, whatever the window: a pick waits for this one window only.
        let menu = self.ivars().menu.take(Instant::now());
        let text = match request_url(action) {
            Requested::Nothing => None,
            Requested::Text(text) => Some(text),
            Requested::TooLong(units) => {
                // A window for an address over 2 MiB is blocked, with no address: nil for WebKit,
                // no view, and the engine lists a pop-up with none (it is never opened, whatever the
                // click: `gesture: false`). The click's word is spent as for any window.
                crate::text::refuse_url("a window.open", units);
                let _spent = self.take_gesture();
                self.send(WebEvent::Opened {
                    opener,
                    surface: None,
                    url: None,
                    gesture: false,
                    background: false,
                });
                return None;
            }
        };
        // A menu pick is the person's own; a page's click is spent only when there is none.
        let gesture = menu.is_some() || self.take_gesture();
        if let Some(url) = text.as_deref().and_then(|t| ExternalUrl::parse(t).ok()) {
            self.send(WebEvent::ExternalScheme {
                tab: opener,
                url,
                gesture,
            });
            return None;
        }
        let url = text
            .as_deref()
            .and_then(|u| SiteUrl::parse(u).ok())
            .filter(|u| !u.is_internal() && u.as_str() != "about:blank");
        // F-G: the opener's page is on a site the person allowed (`Settings::popup_sites`, as the
        // engine told us: `WkEngine::set_popup_sites`).
        let allowed_site = self
            .committed_page()
            .as_ref()
            .and_then(emblem_domain::popups::site_of)
            .is_some_and(|site| popups.site_allowed(&site));
        let mut made = None;
        let (surface, background) =
            match window_plan(menu, gesture, allowed_site, popups.has_room(opener)) {
                WindowPlan::Download => {
                    if let Some(url) = &url {
                        self.download_address(web, url);
                    }
                    return None;
                }
                WindowPlan::Tab { background } => (None, background),
                WindowPlan::Pending => {
                    made = popups.open_pending(configuration, opener, gesture);
                    (made.as_ref().map(|(surface, _)| *surface), false)
                }
                WindowPlan::NoView => (None, false),
            };
        self.send(WebEvent::Opened {
            opener,
            surface,
            url,
            gesture,
            background,
        });
        made.map(|(_, web)| web)
    }

    /// The context menu is about to show (`context_menu::PageView`): its new-window and download
    /// items are changed or dropped (`context_menu::apply`), with this delegate as their target.
    pub(crate) fn rewrite_menu(&self, menu: &NSMenu) {
        let opens = !self.ivars().reader && self.tab().is_some();
        let entries = context_menu::apply(menu, opens, AsRef::<AnyObject>::as_ref(self));
        if let Ok(mut kept) = self.ivars().menu_items.try_borrow_mut() {
            *kept = entries;
        }
    }

    /// The person picked a changed item (`emblemMenuChosen:`): its intent waits for the window
    /// WebKit asks for (`MenuChoice`), and WebKit's own action runs, as if it had been picked.
    fn run_menu_choice(&self, sender: Option<&AnyObject>) {
        let Some(sender) = sender else {
            return;
        };
        let found = self.ivars().menu_items.try_borrow().ok().and_then(|items| {
            items
                .iter()
                .find(|e| std::ptr::eq(AsRef::<AnyObject>::as_ref(&*e.chosen), sender))
                .map(|e| (e.intent, e.via.clone(), e.target.clone(), e.action))
        });
        let Some((intent, via, target, action)) = found else {
            return;
        };
        self.ivars().menu.arm(intent, Instant::now());
        let app = NSApplication::sharedApplication(self.mtm());
        // SAFETY: the action, target and sender are those WebKit gave the item (`via`, a live
        // menu item of the menu just shown), sent on the main thread as AppKit would have.
        let sent = unsafe {
            app.sendAction_to_from(
                action,
                target.as_deref(),
                Some(AsRef::<AnyObject>::as_ref(&*via)),
            )
        };
        if !sent {
            self.ivars().menu.clear();
        }
    }

    /// "Download …" from the context menu: `url` downloads from this view, on its data store
    /// (a private tab's is its own: R4, `download`), as the person's own (no question).
    fn download_address(&self, web: &WKWebView, url: &SiteUrl) {
        let Some(ns_url) = NSURL::URLWithString(&NSString::from_str(url.as_str())) else {
            return;
        };
        let request = NSURLRequest::requestWithURL(&ns_url);
        let me = objc2::rc::Weak::new(self);
        let done = RcBlock::new(move |download: std::ptr::NonNull<WKDownload>| {
            wk::guard(|| {
                // SAFETY: WebKit passes a live download, alive for the call.
                let download = unsafe { download.as_ref() };
                if let Some(me) = me.load() {
                    me.adopt_download(download, true);
                }
            })
        });
        // SAFETY: a live view and request on the main thread; WebKit copies the handler and calls
        // it once.
        unsafe { web.startDownloadUsingRequest_completionHandler(&request, &done) };
    }

    /// A pending view made without a gesture (a site on the allow list): the opener vouched for
    /// nothing, so the window's first navigation is not the person's (a download from it asks).
    pub(crate) fn forget_opener_gesture(&self) {
        self.ivars().opener_gesture.set(None);
    }

    /// The policy for a navigation (see the module docs).
    fn policy(&self, web: &WKWebView, action: &WKNavigationAction) -> WKNavigationActionPolicy {
        // A reading view lets its first load in and nothing else (`Gate`), in any frame.
        if self.ivars().reader {
            let allowed = self
                .ivars()
                .gate
                .try_borrow_mut()
                .is_ok_and(|mut gate| gate.allows(is_main_frame(action)));
            return if allowed {
                WKNavigationActionPolicy::Allow
            } else {
                WKNavigationActionPolicy::Cancel
            };
        }
        let text = match request_url(action) {
            Requested::Nothing => return WKNavigationActionPolicy::Allow,
            Requested::Text(text) => text,
            // Over 2 MiB: the navigation does not happen (Chrome's behaviour), in any frame. It was
            // never copied, parsed or kept; the view stays on its page, so the tab's address and
            // the page agree.
            Requested::TooLong(units) => {
                crate::text::refuse_url("a navigation", units);
                // The engine's own load that this cancels is over (WebKit says nothing for a policy
                // cancel): `LoadFinished`, once, or the tab would show it loading for ever.
                let over = is_main_frame(action)
                    && self
                        .ivars()
                        .loads
                        .try_borrow_mut()
                        .is_ok_and(|mut loads| loads.cancelled_unstarted());
                if over {
                    self.load_over();
                }
                return WKNavigationActionPolicy::Cancel;
            }
        };
        let scheme = text
            .split_once(':')
            .map(|(s, _)| s.to_ascii_lowercase())
            .unwrap_or_default();
        match classify(&scheme) {
            // `<a download>`, or a click that asks for one: a download, not a navigation.
            // SAFETY: a property read of a live navigation action on the main thread.
            Scheme::Web if unsafe { action.shouldPerformDownload() } => {
                WKNavigationActionPolicy::Download
            }
            Scheme::Web => match self.new_tab_click(action) {
                Some(background) => {
                    if let Some(opener) = self.tab() {
                        let url = SiteUrl::parse(&text).ok().filter(|u| !u.is_internal());
                        self.send(WebEvent::Opened {
                            opener,
                            surface: None,
                            url,
                            gesture: true,
                            background,
                        });
                    }
                    WKNavigationActionPolicy::Cancel
                }
                None => {
                    if is_main_frame(action) {
                        // The page this navigation makes is on the destination's host: its sheet
                        // goes on now, before the document exists, so what the person hid there
                        // never paints. (Only for a web address: a `javascript:` or `about:` URL
                        // is not a new page on another host.)
                        if matches!(scheme.as_str(), "http" | "https") {
                            self.curtain_arm(web, curtain::host_of_text(&text).as_deref());
                        }
                        let server = SiteUrl::parse(&text).ok().as_ref().and_then(server_of);
                        // SAFETY: a property read of a live view on the main thread.
                        let current = unsafe { web.URL() }
                            .and_then(|u| u.absoluteString())
                            .and_then(|u| crate::text::url_text(&u).ok());
                        let same_document = current
                            .as_deref()
                            .is_some_and(|current| is_fragment_change(current, &text));
                        if let Ok(mut loads) = self.ivars().loads.try_borrow_mut() {
                            // The navigation that starts from this decision follows a gesture
                            // if the person clicked or typed on the page just before. Nothing is
                            // inherited from the load in flight: a script's `location = …`
                            // while a page is still loading is a navigation of its own (a
                            // redirect is the same navigation as its start: `Loads::gesture`).
                            // The navigation takes the gesture's one trusted download, whether
                            // or not it becomes one: a click is one navigation or one file. Not a
                            // change of the page's own fragment: nothing loads, it is not the
                            // click's navigation, and the page's script (a bench page that clicks
                            // its own link on `hashchange`) still has the gesture for its download.
                            let recent =
                                !same_document && self.ivars().ledger.take_download(Instant::now());
                            loads.will_start(recent);
                            loads.main_target(server);
                        }
                    }
                    WKNavigationActionPolicy::Allow
                }
            },
            Scheme::Ours => WKNavigationActionPolicy::Cancel,
            Scheme::Other => {
                if let Ok(url) = ExternalUrl::parse(&text) {
                    self.send(WebEvent::ExternalScheme {
                        tab: self.tab_or_held(),
                        url,
                        gesture: self.take_gesture(),
                    });
                }
                WKNavigationActionPolicy::Cancel
            }
        }
    }

    /// `Some(background)` for a link the person ⌘-clicked (⇧⌘: `background` false) or
    /// middle-clicked, with a real gesture on the page (spent here); `None` for anything else.
    fn new_tab_click(&self, action: &WKNavigationAction) -> Option<bool> {
        // SAFETY: property reads of a live navigation action on the main thread.
        let (kind, flags, button) = unsafe {
            (
                action.navigationType(),
                action.modifierFlags(),
                action.buttonNumber(),
            )
        };
        let wants_tab = flags.contains(NSEventModifierFlags::Command) || button == MIDDLE_BUTTON;
        (kind == WKNavigationType::LinkActivated
            && wants_tab
            && self.tab().is_some()
            // Asked last, so only a ⌘- or middle click on a link spends the gesture.
            && self.take_gesture())
        .then_some(!flags.contains(NSEventModifierFlags::Shift))
    }
}

/// The site that asks a page's dialog: the frame's security origin (`scheme://host[:port]/`).
/// When the origin has no host (a `file:` page, an opaque origin): for the main frame, the
/// view's page, else `about:blank`; for a sub-frame, `None`, and the dialog is answered with a
/// cancel and never shown. A sandboxed or `srcdoc` ad frame on `bank.example` must never get
/// "bank.example says: re-enter your password".
fn origin_of(web: &WKWebView, frame: &WKFrameInfo) -> Option<SiteUrl> {
    // SAFETY: property reads of live objects on the main thread.
    let (scheme, host, port, main) = unsafe {
        let o = frame.securityOrigin();
        (
            o.protocol().to_string(),
            o.host().to_string(),
            o.port(),
            frame.isMainFrame(),
        )
    };
    let port = u16::try_from(port).ok().filter(|p| *p != 0);
    if !host.is_empty()
        && let Some(url) = origin_for(&scheme, &host, port)
    {
        return Some(url);
    }
    if !main {
        return None;
    }
    // SAFETY: a property read of a live view on the main thread.
    let page = unsafe { web.URL() }.and_then(|u| u.absoluteString());
    page.and_then(|u| crate::text::url_text(&u).ok())
        .and_then(|u| SiteUrl::parse(&u).ok())
        .or_else(|| SiteUrl::parse("about:blank").ok())
}

/// The site WebKit names for a camera or microphone request (#80): `scheme://host[:port]/`, or
/// `None` when the origin has no host (opaque, `file:`), which is then refused.
fn security_origin(origin: &WKSecurityOrigin) -> Option<SiteUrl> {
    // SAFETY: property reads of a live `WKSecurityOrigin` on the main thread (a delegate call).
    let (scheme, host, port) = unsafe {
        (
            origin.protocol().to_string(),
            origin.host().to_string(),
            origin.port(),
        )
    };
    let port = u16::try_from(port).ok().filter(|p| *p != 0);
    if host.is_empty() {
        return None;
    }
    origin_for(&scheme, &host, port)
}

/// `scheme://host[:port]/` as a `SiteUrl` (an IPv6 host in brackets).
fn origin_for(scheme: &str, host: &str, port: Option<u16>) -> Option<SiteUrl> {
    let host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    let port = port.map(|p| format!(":{p}")).unwrap_or_default();
    SiteUrl::parse(&format!("{scheme}://{host}{port}/")).ok()
}

/// Is `action` a navigation of the view's main frame?
fn is_main_frame(action: &WKNavigationAction) -> bool {
    // SAFETY: property reads of a live navigation action and its frame on the main thread.
    unsafe { action.targetFrame() }.is_some_and(|f| unsafe { f.isMainFrame() })
}

/// What a navigation action asks for.
enum Requested {
    /// No address (a request without a URL).
    Nothing,
    /// The address, as text.
    Text(String),
    /// An address over `text::MAX_COMMITTED_URL_UNITS` UTF-16 units (this many), none of it copied.
    TooLong(usize),
}

/// The URL a navigation action asks for. Its length is read first (`text::url_text`): one over the
/// limit is `TooLong` and is never copied, parsed or kept.
fn request_url(action: &WKNavigationAction) -> Requested {
    // SAFETY: property reads of a live navigation action and its request on the main thread.
    let request = unsafe { action.request() };
    match request.URL().and_then(|u| u.absoluteString()) {
        None => Requested::Nothing,
        Some(text) => match crate::text::url_text_for_policy(&text) {
            Ok(text) => Requested::Text(text),
            Err(units) => Requested::TooLong(units),
        },
    }
}

/// Is a navigation to `requested` only a change of the fragment of the page at `current`? That is a
/// same-document navigation (nothing loads, `didSameDocumentNavigation`): the two are the same address
/// but for the fragment, and `requested` has one. A request with no fragment is a load of the page
/// (a reload, the address bar), even of the very address it is on.
fn is_fragment_change(current: &str, requested: &str) -> bool {
    let Some((requested_base, _fragment)) = requested.split_once('#') else {
        return false;
    };
    let current_base = current.split_once('#').map_or(current, |(base, _)| base);
    !current_base.is_empty() && requested_base == current_base
}

/// The site of a URL that is over the limit (`backstop_origin`), from its own scheme, host and port,
/// each read with a cap: none of the address's text is copied.
fn site_of_url(url: &NSURL) -> Option<SiteUrl> {
    let (scheme, host, port) = (url.scheme(), url.host(), url.port());
    backstop_origin(
        scheme.and_then(|s| crate::text::text_of(&s, MAX_SCHEME_UNITS)),
        host.and_then(|h| crate::text::text_of(&h, MAX_HOST_UNITS)),
        port.and_then(|p| u16::try_from(p.as_i32()).ok())
            .filter(|p| *p != 0),
    )
}

/// The longest scheme and host `site_of_url` reads: a host name is at most 253 bytes.
const MAX_SCHEME_UNITS: usize = 16;
const MAX_HOST_UNITS: usize = 253;

/// An address that committed over the limit, as the site it is on: `scheme://host[:port]/` from the
/// URL's own scheme, host and port (read with caps, never the whole address), or `about:blank` when
/// they do not make a site a tab can have. The tab shows this, and the view's page is on that site.
fn backstop_origin(
    scheme: Option<String>,
    host: Option<String>,
    port: Option<u16>,
) -> Option<SiteUrl> {
    let site = match (scheme, host) {
        (Some(scheme), Some(host))
            if !host.is_empty()
                && host.len() <= MAX_HOST_UNITS
                && scheme.len() <= MAX_SCHEME_UNITS =>
        {
            origin_for(&scheme, &host, port)
        }
        _ => None,
    };
    site.or_else(|| SiteUrl::parse("about:blank").ok())
}

/// `NSURLErrorCancelled` in `NSURLErrorDomain`: what a superseded navigation fails with.
fn is_cancelled(error: &NSError) -> bool {
    error.code() == NSURLErrorCancelled && error_domain(error) == ErrorDomain::Url
}

/// The domain of a failed load's `NSError`: what its code means depends on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ErrorDomain {
    /// `NSURLErrorDomain`: the URL loading system (names, connections, time-outs, certificates).
    Url,
    /// `WebKitErrorDomain`: WebKit's own reasons (a policy that took the load, a download).
    WebKit,
    /// `WKErrorDomain`: the web view itself (its process went, it was invalidated). The crash
    /// path says what there is to say.
    View,
    /// Any other (a `POSIX` or `CFNetwork` error that came through as it was).
    Other,
}

/// `WebKitErrorFrameLoadInterruptedByPolicyChange`: the policy decision took the load (a
/// download took over, a navigation Emblem cancelled: a ⌘-click, a link for another app).
const WEBKIT_FRAME_LOAD_INTERRUPTED: NSInteger = 102;
/// `WebKitErrorPlugInWillHandleLoad`: something else shows it.
const WEBKIT_PLUGIN_WILL_HANDLE_LOAD: NSInteger = 204;

// The `NSURLErrorDomain` codes `load_failure` reads, named so they can be patterns.
const CANCELLED: NSInteger = NSURLErrorCancelled;
const SIGN_IN_CANCELLED: NSInteger = NSURLErrorUserCancelledAuthentication;
const SIGN_IN_REQUIRED: NSInteger = NSURLErrorUserAuthenticationRequired;
const TLS_FIRST: NSInteger = NSURLErrorClientCertificateRequired; // -1206
const TLS_LAST: NSInteger = NSURLErrorSecureConnectionFailed; // -1200
const FILE_FIRST: NSInteger = NSURLErrorFileOutsideSafeArea; // -1104
const FILE_LAST: NSInteger = NSURLErrorFileDoesNotExist; // -1100
const NO_SUCH_HOST: NSInteger = NSURLErrorCannotFindHost;
const DNS_FAILED: NSInteger = NSURLErrorDNSLookupFailed;
const CANNOT_CONNECT: NSInteger = NSURLErrorCannotConnectToHost;
const TIMED_OUT: NSInteger = NSURLErrorTimedOut;
const NOT_CONNECTED: NSInteger = NSURLErrorNotConnectedToInternet;
const ROAMING_OFF: NSInteger = NSURLErrorInternationalRoamingOff;
const CALL_IS_ACTIVE: NSInteger = NSURLErrorCallIsActive;
const DATA_NOT_ALLOWED: NSInteger = NSURLErrorDataNotAllowed;

fn error_domain(error: &NSError) -> ErrorDomain {
    let domain = error.domain();
    // SAFETY: reading an immutable framework constant.
    let url = unsafe { NSURLErrorDomain };
    if *domain == *url {
        return ErrorDomain::Url;
    }
    match domain.to_string().as_str() {
        "WebKitErrorDomain" => ErrorDomain::WebKit,
        "WKErrorDomain" => ErrorDomain::View,
        _ => ErrorDomain::Other,
    }
}

/// Why a main-frame load that failed before it became a page failed, as one of the fixed reasons
/// the person is told (`LoadFailure`), from the error's domain and code alone (never its text).
/// `None` for a failure that is no news to them or is said elsewhere:
/// - a cancel (`NSURLErrorCancelled`, -999): a newer navigation replaced it, or the person pressed
///   Stop;
/// - WebKit's policy taking the load (102: a download took over, a navigation Emblem cancelled)
///   or a plug-in handling it (204);
/// - a certificate or TLS failure (-1200 to -1206): the certificate question (`Dialog
///   {CertError}`) is how that is said;
/// - a sign-in the person cancelled or did not give (-1012, -1013);
/// - a `file:` address's own errors (-1100 to -1104): nothing a server did;
/// - the web view's own errors (`WKErrorDomain`).
///
/// Every other code is `Other` ("could not be loaded"): a failure is never silent.
pub(crate) fn load_failure(domain: ErrorDomain, code: NSInteger) -> Option<LoadFailure> {
    match domain {
        ErrorDomain::Url => match code {
            CANCELLED
            | SIGN_IN_CANCELLED
            | SIGN_IN_REQUIRED
            | TLS_FIRST..=TLS_LAST
            | FILE_FIRST..=FILE_LAST => None,
            NO_SUCH_HOST | DNS_FAILED => Some(LoadFailure::NotFound),
            CANNOT_CONNECT => Some(LoadFailure::Refused),
            TIMED_OUT => Some(LoadFailure::TimedOut),
            NOT_CONNECTED | ROAMING_OFF | CALL_IS_ACTIVE | DATA_NOT_ALLOWED => {
                Some(LoadFailure::Offline)
            }
            _ => Some(LoadFailure::Other),
        },
        ErrorDomain::WebKit => match code {
            WEBKIT_FRAME_LOAD_INTERRUPTED | WEBKIT_PLUGIN_WILL_HANDLE_LOAD => None,
            _ => Some(LoadFailure::Other),
        },
        ErrorDomain::View => None,
        ErrorDomain::Other => Some(LoadFailure::Other),
    }
}

/// The address a failed load was going to (`NSURLErrorFailingURLErrorKey`), without any
/// `user:pass@` (it is only ever shown as its host). `None` when the error does not say, or the
/// address is over the length a tab's address may have, or is not one a tab can have.
fn failing_url(error: &NSError) -> Option<SiteUrl> {
    // SAFETY: reading an immutable framework constant.
    let key = unsafe { NSURLErrorFailingURLErrorKey };
    let text = error
        .userInfo()
        .objectForKey(key)
        .and_then(|u| u.downcast::<NSURL>().ok())?
        .absoluteString()?;
    match crate::text::read_url(&text) {
        crate::text::UrlRead::Url(url) => SiteUrl::parse(&url.display_without_credentials()).ok(),
        crate::text::UrlRead::TooLong(_) | crate::text::UrlRead::Unusable => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bench check 2 (a regression of A5): a navigation that only changes the fragment of the page the
    /// view is on is a SAME-DOCUMENT navigation (nothing loads; `didSameDocumentNavigation`), not the
    /// click's navigation, and must not take the gesture's one trusted download. Anything else does:
    /// another page, another query, a navigation with no fragment (a load of the page itself).
    #[test]
    fn only_a_change_of_the_fragment_of_the_page_it_is_on_is_a_same_document_navigation() {
        let page = "https://a.example/x?q=1";
        for (current, requested, same) in [
            (page, "https://a.example/x?q=1#go-1", true),
            (
                "https://a.example/x?q=1#go-1",
                "https://a.example/x?q=1#go-2",
                true,
            ),
            (page, "https://a.example/x?q=1#", true),
            // Not the same document: another path, query, host, scheme or port.
            (page, "https://a.example/y?q=1#go-1", false),
            (page, "https://a.example/x?q=2#go-1", false),
            (page, "https://a.example/x#go-1", false),
            (page, "https://b.example/x?q=1#go-1", false),
            (page, "http://a.example/x?q=1#go-1", false),
            (page, "https://a.example:8443/x?q=1#go-1", false),
            // No fragment in the request: a load of the page (a reload, the address bar), whatever
            // the page it is on.
            (page, page, false),
            ("https://a.example/x?q=1#go-1", page, false),
            // Nothing to compare with.
            ("", "https://a.example/x#go", false),
        ] {
            assert_eq!(
                is_fragment_change(current, requested),
                same,
                "{current:?} -> {requested:?}"
            );
        }
    }

    /// WC-2: a navigation the policy cancels before it ever started (an address over 2 MiB) ends the
    /// load the engine asked for, once: the engine set the tab loading when it asked, and WebKit sends
    /// nothing for a policy cancel (measured), so without this the tab shows a spinner for ever. Only
    /// the engine's own load that has not started provisionally is ended; a started one, a page's own
    /// navigation and nothing in flight are not, and a later failure report of the same navigation
    /// does not end it a second time.
    #[test]
    fn a_navigation_cancelled_by_the_policy_before_it_started_ends_the_engines_load_once() {
        // The engine's load, named by `loadRequest` and not yet started: cancelled, ended once.
        let mut l = Loads::default();
        l.requested(1);
        assert!(l.cancelled_unstarted());
        assert!(!l.engine_load());
        assert!(
            !l.ended(Some(1), true),
            "a later report of it ends nothing more"
        );
        // Nothing in flight, or a load that has started: not this one's to end.
        let mut none = Loads::<u32>::default();
        assert!(!none.cancelled_unstarted());
        let mut started = Loads::default();
        started.requested(1);
        started.started(Some(1));
        assert!(!started.cancelled_unstarted());
        assert!(started.engine_load(), "the started load goes on");
        // A page's own navigation (a script's `location =`) is no load of the engine's.
        let mut page = Loads::default();
        page.will_start(false);
        page.started(Some(2));
        assert!(!page.cancelled_unstarted());
        assert!(page.ended(Some(2), false));
        // The engine's load goes on when the page's navigation is the one cancelled after it started.
        let mut both = Loads::default();
        both.requested(3);
        both.started(Some(3));
        both.started(Some(4));
        assert!(!both.cancelled_unstarted());
    }

    /// WA-2's backstop: an address that committed over the limit is reported as its site, read from
    /// the URL's own parts (never the whole text).
    #[test]
    fn a_page_that_committed_too_long_an_address_is_reported_as_its_site() {
        let origin = |s: Option<&str>, h: Option<&str>, p: Option<u16>| {
            backstop_origin(s.map(str::to_owned), h.map(str::to_owned), p)
                .map(|u| u.as_str().to_owned())
                .unwrap_or_default()
        };
        assert_eq!(
            origin(Some("https"), Some("evil.test"), Some(8443)),
            "https://evil.test:8443/"
        );
        assert_eq!(origin(Some("http"), Some("a.test"), None), "http://a.test/");
        assert_eq!(
            origin(Some("https"), Some("::1"), Some(9)),
            "https://[::1]:9/"
        );
        // No host, a scheme a tab cannot have, or a host no name can be: the blank page, never the
        // old site and never part of the long address.
        assert_eq!(origin(Some("https"), None, None), "about:blank");
        assert_eq!(origin(None, Some("a.test"), None), "about:blank");
        assert_eq!(
            origin(Some("javascript"), Some("a.test"), None),
            "about:blank"
        );
        assert_eq!(
            origin(Some("https"), Some(&"a".repeat(300)), None),
            "about:blank"
        );
    }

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
    fn a_gesture_belongs_to_the_navigation_it_started_and_never_to_the_next() {
        let mut l = Loads::default();
        assert!(!l.gesture_load());
        // A click, then its navigation: it has the gesture, and so do its redirects (the same
        // navigation: their decisions come with no new start).
        l.will_start(true);
        l.started(Some(1));
        assert!(l.gesture_load());
        l.will_start(false);
        assert!(l.gesture_load(), "a redirect of it");
        // The page committed and goes on loading (a subresource hangs): it is still in flight,
        // and a navigation a script starts now is another one, with no gesture of its own.
        l.main_done();
        assert!(l.gesture_load());
        l.will_start(false);
        l.started(Some(2));
        assert!(
            !l.gesture_load(),
            "a script's navigation does not inherit it"
        );
        // What was decided for one navigation is not kept for the next.
        l.will_start(true);
        l.started(Some(3));
        assert!(l.gesture_load());
        l.will_start(false);
        l.started(Some(4));
        assert!(!l.gesture_load());
        // A start that cannot be named earns nothing, and an end leaves nothing.
        l.will_start(true);
        l.started(Some(5));
        l.started(None);
        assert!(!l.gesture_load());
        l.will_start(true);
        l.started(Some(6));
        assert!(l.ended(Some(6), false));
        assert!(!l.gesture_load());
        // The first navigation of a window a click opened is trusted by name, and only it.
        l.started(Some(7));
        assert!(!l.gesture_load());
        l.trust_latest();
        assert!(l.gesture_load());
        l.started(Some(8));
        assert!(!l.gesture_load());
        // The engine's own load is the engine's (`engine_load`), not a gesture's.
        l.requested(9);
        assert!(!l.gesture_load() && l.engine_load());
        // With nothing in flight there is nothing to trust.
        l.crashed();
        l.trust_latest();
        assert!(!l.gesture_load());
    }

    /// Task 6 carry-over (Task 17): a decision whose navigation never starts (it became a
    /// download, the engine asked for another load, the page crashed) leaves no gesture for the
    /// next navigation that starts without a decision of its own.
    #[test]
    fn an_orphan_decision_lends_its_gesture_to_no_later_start() {
        let mut l = Loads::default();
        // The engine's own load (the address bar) starts after an orphaned gestured decision.
        l.will_start(true);
        l.requested(1);
        l.started(Some(1));
        assert!(!l.gesture_load() && l.engine_load());
        // The decided navigation became a download.
        l.will_start(true);
        let _ = l.became_download();
        l.started(Some(2));
        assert!(!l.gesture_load());
        // The page crashed between its decision and its start.
        l.will_start(true);
        l.crashed();
        l.started(Some(3));
        assert!(!l.gesture_load());
        // A decision followed by its own start still has its gesture.
        l.will_start(true);
        l.started(Some(4));
        assert!(l.gesture_load());
    }

    #[test]
    fn only_the_engines_own_load_is_the_engines() {
        let mut l = Loads::default();
        assert!(!l.engine_load());
        l.requested(1);
        assert!(l.engine_load());
        l.started(Some(1));
        assert!(l.engine_load());
        // The page starts its own navigation: not the engine's.
        l.started(Some(2));
        assert!(!l.engine_load());
        assert!(l.ended(Some(2), false));
        assert!(!l.engine_load());
    }

    #[test]
    fn a_load_that_becomes_a_download_ends_once() {
        let mut l = Loads::default();
        l.requested(1);
        l.started(Some(1));
        l.main_target(Some("a.test:80".to_owned()));
        // The response became a download: the load ends now, once.
        assert!(l.became_download());
        assert!(!l.asks_about("a.test:80"));
        // WebKit's later report of that navigation sends nothing.
        assert!(!l.ended(Some(1), false));
        // Nothing in flight: nothing to end.
        assert!(!l.became_download());
        // The next load ends as usual.
        l.requested(2);
        assert!(l.ended(Some(2), false));
    }

    #[test]
    fn only_a_main_frame_response_becomes_a_download() {
        assert!(response_is_download(true, false, false));
        assert!(response_is_download(true, true, true));
        assert!(!response_is_download(true, true, false));
        assert!(!response_is_download(false, false, true));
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

    #[test]
    fn schemes_are_web_ours_or_another_apps() {
        for web in [
            "http",
            "https",
            "about",
            "data",
            "blob",
            "file",
            "javascript",
            "",
        ] {
            assert_eq!(classify(web), Scheme::Web, "{web}");
        }
        assert_eq!(classify("emblem"), Scheme::Ours);
        for other in ["mailto", "tel", "zoommtg", "x-apple-data-detectors"] {
            assert_eq!(classify(other), Scheme::Other, "{other}");
        }
    }

    #[test]
    fn held_events_coalesce_titles_cap_and_retarget() {
        let mut held = Vec::new();
        let title = |t: &str| WebEvent::Title {
            tab: NO_TAB,
            title: t.to_owned(),
        };
        hold(&mut held, title("a"));
        hold(&mut held, WebEvent::LoadFinished { tab: NO_TAB });
        hold(&mut held, title("b"));
        assert_eq!(held, [WebEvent::LoadFinished { tab: NO_TAB }, title("b")]);
        for _ in 0..100 {
            hold(&mut held, WebEvent::LoadFinished { tab: NO_TAB });
        }
        assert_eq!(held.len(), HELD_CAP);
        assert_eq!(
            retarget(title("b"), TabId(7)),
            WebEvent::Title {
                tab: TabId(7),
                title: "b".to_owned()
            }
        );
        assert_eq!(
            retarget(WebEvent::LoadFinished { tab: NO_TAB }, TabId(7)),
            WebEvent::LoadFinished { tab: TabId(7) }
        );
    }

    /// The selector in `define_class!` cannot name the constant, so this ties the two.
    #[test]
    fn the_delegate_has_the_same_document_spi_method() {
        let name = std::ffi::CString::new(crate::spi::SAME_DOCUMENT).unwrap();
        let sel = objc2::runtime::Sel::register(&name);
        assert!(<Delegate as objc2::ClassType>::class().responds_to(sel));
    }

    #[test]
    fn servers_compare_by_host_and_port() {
        let key = |scheme, host, port| server_key(scheme, host, port);
        assert_eq!(
            key("https", "Bank.Example.", None),
            Some("bank.example:443".to_owned())
        );
        assert_eq!(
            key("HTTP", "a.example", None),
            Some("a.example:80".to_owned())
        );
        assert_eq!(
            key("https", "a.example", Some(8443)),
            Some("a.example:8443".to_owned())
        );
        assert_eq!(key("https", "[::1]", None), key("https", "::1", Some(443)));
        assert_eq!(key("ftp", "a.example", None), None);
        assert_eq!(key("https", "", None), None);
        let url = |s: &str| SiteUrl::parse(s).unwrap();
        assert_eq!(
            server_of(&url("https://www.bank.example/login")),
            key("https", "www.bank.example", Some(443))
        );
        assert_eq!(server_of(&url("about:blank")), None);
    }

    #[test]
    fn only_the_main_frames_server_may_ask_about_a_certificate() {
        let mut l: Loads<u32> = Loads::default();
        let bank = "bank.example:443";
        assert!(!l.asks_about(bank), "nothing in flight");
        l.main_target(Some(bank.to_owned()));
        l.requested(1);
        assert!(l.asks_about(bank));
        // A subresource or a frame on another server, or another port, never asks.
        assert!(!l.asks_about("ads.example:443"));
        assert!(!l.asks_about("bank.example:8443"));
        // A redirect moves it.
        l.main_target(Some("login.bank.example:443".to_owned()));
        assert!(!l.asks_about(bank) && l.asks_about("login.bank.example:443"));
        // Once the page committed, nothing asks.
        l.main_done();
        assert!(!l.asks_about("login.bank.example:443"));
        // A load that ends, or a crash, ends it too.
        l.main_target(Some(bank.to_owned()));
        l.started(Some(1));
        assert!(l.ended(Some(1), true));
        assert!(!l.asks_about(bank));
        l.main_target(Some(bank.to_owned()));
        l.crashed();
        assert!(!l.asks_about(bank));
        // An older navigation's end does not end the one in flight.
        l.requested(2);
        l.main_target(Some(bank.to_owned()));
        l.requested(3);
        assert!(!l.ended(Some(2), true));
        assert!(l.asks_about(bank));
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

    /// A failed load's error, as WebKit hands it over: `domain`, `code`, and the address it was
    /// going to under `NSURLErrorFailingURLErrorKey` (when `url` is given).
    fn ns_error(domain: &str, code: NSInteger, url: Option<&str>) -> Retained<NSError> {
        let domain = NSString::from_str(domain);
        let Some(url) = url.and_then(|u| NSURL::URLWithString(&NSString::from_str(u))) else {
            // SAFETY: no user info.
            return unsafe { NSError::errorWithDomain_code_userInfo(&domain, code, None) };
        };
        // SAFETY: reading an immutable framework constant.
        let key = unsafe { NSURLErrorFailingURLErrorKey };
        let value: &AnyObject = &url;
        let info = NSDictionary::<NSString, AnyObject>::from_slices(&[key], &[value]);
        // SAFETY: the dictionary's keys are strings and its values objects, as `userInfo` declares.
        unsafe { NSError::errorWithDomain_code_userInfo(&domain, code, Some(&info)) }
    }

    /// The person is told why a page did not load as one of five fixed reasons, from the error's
    /// domain and code; a cancel (a newer navigation, Stop), a policy change (a download took
    /// over), a certificate (it has its own question), a sign-in the person cancelled, a `file:`
    /// error and the view's own errors say nothing. Anything else is "could not load", never
    /// silence.
    #[test]
    fn each_error_code_gives_its_reason_or_nothing() {
        use ErrorDomain::{Other, Url, View, WebKit};
        use LoadFailure as F;
        let table: &[(ErrorDomain, NSInteger, Option<LoadFailure>)] = &[
            // Cancelled: superseded, or Stop.
            (Url, -999, None),
            // The name does not resolve.
            (Url, -1003, Some(F::NotFound)),
            (Url, -1006, Some(F::NotFound)),
            // Nothing listens, or the server refused.
            (Url, -1004, Some(F::Refused)),
            (Url, -1001, Some(F::TimedOut)),
            // No network.
            (Url, -1009, Some(F::Offline)),
            (Url, -1018, Some(F::Offline)),
            (Url, -1019, Some(F::Offline)),
            (Url, -1020, Some(F::Offline)),
            // The certificate question says these.
            (Url, -1200, None),
            (Url, -1201, None),
            (Url, -1202, None),
            (Url, -1203, None),
            (Url, -1204, None),
            (Url, -1205, None),
            (Url, -1206, None),
            // A sign-in the person cancelled or did not give.
            (Url, -1012, None),
            (Url, -1013, None),
            // `file:` addresses.
            (Url, -1100, None),
            (Url, -1101, None),
            (Url, -1102, None),
            (Url, -1103, None),
            (Url, -1104, None),
            // Everything else is "could not load": a lost connection, a bad response, too many
            // redirects, a code this table does not know.
            (Url, -1005, Some(F::Other)),
            (Url, -1007, Some(F::Other)),
            (Url, -1011, Some(F::Other)),
            (Url, -1, Some(F::Other)),
            (Url, -1199, Some(F::Other)),
            (Url, -1207, Some(F::Other)),
            (Url, -1099, Some(F::Other)),
            (Url, -1105, Some(F::Other)),
            (Url, 0, Some(F::Other)),
            // WebKit: the policy took the load (a download), a plug-in handles it.
            (WebKit, 102, None),
            (WebKit, 204, None),
            // A port WebKit will not use, a load the content blocker stopped: could not load.
            (WebKit, 103, Some(F::Other)),
            (WebKit, 104, Some(F::Other)),
            (WebKit, -999, Some(F::Other)),
            // The view's own errors: the crash path speaks.
            (View, 2, None),
            (View, 3, None),
            (Other, 61, Some(F::Other)),
            // A code of another domain that looks like a cancel is not one.
            (Other, -999, Some(F::Other)),
            (Other, 102, Some(F::Other)),
        ];
        for (domain, code, want) in table {
            assert_eq!(load_failure(*domain, *code), *want, "{domain:?} {code}");
        }
    }

    /// The domain is read from the error itself, and the address it failed on is kept without
    /// its `user:pass@` (the window shows only its host).
    #[test]
    fn the_error_names_its_domain_and_its_address_without_credentials() {
        let refused = ns_error(
            "NSURLErrorDomain",
            -1004,
            Some("http://user:pw@127.0.0.1:9/path?q=1"),
        );
        assert_eq!(error_domain(&refused), ErrorDomain::Url);
        assert!(!is_cancelled(&refused));
        let url = failing_url(&refused);
        assert_eq!(
            url.as_ref().map(SiteUrl::as_str),
            Some("http://127.0.0.1:9/path?q=1")
        );
        assert_eq!(
            load_failure(error_domain(&refused), refused.code()),
            Some(LoadFailure::Refused)
        );

        let cancelled = ns_error("NSURLErrorDomain", -999, None);
        assert!(is_cancelled(&cancelled));
        assert_eq!(failing_url(&cancelled), None);
        assert_eq!(
            load_failure(error_domain(&cancelled), cancelled.code()),
            None
        );

        let download = ns_error("WebKitErrorDomain", 102, Some("https://a.example/f.zip"));
        assert_eq!(error_domain(&download), ErrorDomain::WebKit);
        assert_eq!(load_failure(error_domain(&download), download.code()), None);
        assert_eq!(
            error_domain(&ns_error("WKErrorDomain", 2, None)),
            ErrorDomain::View
        );
        assert_eq!(
            error_domain(&ns_error("NSPOSIXErrorDomain", 61, None)),
            ErrorDomain::Other
        );
        // An address a tab cannot have is not kept.
        let odd = ns_error("NSURLErrorDomain", -1002, Some("gopher://a.example/"));
        assert_eq!(failing_url(&odd), None);
    }

    #[test]
    fn a_held_failure_goes_out_under_its_tab() {
        let failed = WebEvent::LoadFailed {
            tab: NO_TAB,
            url: None,
            why: LoadFailure::TimedOut,
        };
        assert_eq!(
            retarget(failed, TabId(7)),
            WebEvent::LoadFailed {
                tab: TabId(7),
                url: None,
                why: LoadFailure::TimedOut,
            }
        );
    }
}
