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
//! - `-[_WKUserStyleSheet initWithSource:forWKWebView:forMainFrameOnly:includeMatchPatternStrings:
//!   excludeMatchPatternStrings:baseURL:level:contentWorld:]` and `-[WKUserContentController
//!   _removeUserStyleSheet:]`: a user style sheet **for one host**, added to and taken off one view's
//!   controller (the Curtain, `curtain`). The match pattern (`*://host/*`) is what makes it safe to
//!   share: a window a page opens shares its opener's controller, so a sheet without a pattern
//!   would hide the opener's things in the pop-up's page and the other way round. The level is the
//!   user's (`_WKUserStyleLevelUser`), so its `!important` beats a page's own `!important`
//!   (measured: WindowServer test `hidden_beats_the_pages_own_important`). Without the three
//!   selectors nothing is hidden by sheet and the Curtain says so (`curtain::Sheets`), and the
//!   picker still runs.
//! - `-[WKPreferences _setAllowsPictureInPictureMediaPlayback:]`: lets a view's pages use picture in
//!   picture (`Effect::PictureInPicture`, ⇧⌘P and `float_on_leave`). **Which class has it was
//!   asked of the runtime, not guessed:** on macOS 27.2 `WKPreferences` answers
//!   `_setAllowsPictureInPictureMediaPlayback:` (and its getter
//!   `_allowsPictureInPictureMediaPlayback`) and `WKWebViewConfiguration` does not (measured with
//!   `respondsToSelector:` and `class_copyMethodList` on live instances; `WKWebView` itself has
//!   only `_canTogglePictureInPicture`, `_isPictureInPictureActive` and `_togglePictureInPicture`,
//!   which Emblem does not use). It is set once on the preferences of each normal view's
//!   configuration when the view is made (`WkEngine::make_view`), never for a reading view, and never when
//!   the selector is missing: then `Capabilities::pip` is false and `pip.toggle` says so.
//! - `-[WKWebView _allMediaPresentationsClosed]`, `_isInFullscreen` and `_isPictureInPictureActive`:
//!   does this view's page float a video right now? The native truth, read without a script and
//!   without a page event (`picture_in_picture_active`, `WebEngine::pip_active`): the engine asks it
//!   before the sleeper runs, because a page can swallow the `leavepictureinpicture` event our
//!   listener waits for, or float a video with its own controls. **`_isPictureInPictureActive`
//!   (found by the same runtime probe as the preferences setter above) stays NO while a video that
//!   the DOM API floated is up** (measured), so the one that follows the window is
//!   `_allMediaPresentationsClosed`. Each is asked with `respondsToSelector:` first; without them the
//!   answer is `None` and the engine keeps the flag as the page's events left it.
//! - `-[WKNavigationDelegate _webView:navigation:didSameDocumentNavigation:]`: not a call but a
//!   private delegate method WebKit calls when it has one (`delegates.rs`). A same-document
//!   navigation (a fragment, `pushState`) gets no `didFinishNavigation:`, so this is how a
//!   `Navigate` to `#frag` that the engine started still ends in `LoadFinished`. Without it such
//!   a load ends only through `tab.wait`'s timeout.

//! - **The Web Inspector** (P3e, `page.inspect`, flag `web_inspector`): `-[WKWebView _inspector]`
//!   (an `_WKInspector`), then on it `isVisible`, `show`, `close`, `showConsole`,
//!   `toggleElementSelection`, `detach` and `setDelegate:`, and `-[WKPreferences _setDeveloperExtrasEnabled:]` on
//!   the one view being inspected, just before a show (never at view creation; `isInspectable` is
//!   never set). Each is asked with `respondsToSelector:` first: a missing getter is no answer, a
//!   missing action does nothing. `Capabilities::inspector` is `WKWebView` answering `_inspector`.
//!   **Asked of the live object on macOS 27.2.1 (build 26B131)** (WindowServer test
//!   `inspector_capability_matches_the_runtime`): `_inspector` answers an `_WKInspector`, which
//!   answers `isVisible`, `show`, `close`, `hide`, `showConsole`, `toggleElementSelection`,
//!   `connect`, `isConnected`, `isFront`, `attach` and `detach`, and **not** `isAttached`. A
//!   `detach` sent before `show` makes the inspector open in a window of its own
//!   (`_WKInspectorWindow`, "Web Inspector — <host> — <title>") and the page view keeps its
//!   frame; one sent right after `show` is too early (the inspector docks: a
//!   `WKInspectorWKWebView` beside the page in its superview, the page shrunk from 600 to 150
//!   points), and one sent once it is visible undocks it. WebKit remembers a docked inspector: after
//!   an `attach`, a close and a reopen, a `detach` before `show` no longer helps. So
//!   `page_tools::inspect` sends `detach` first and also sets the inspector's delegate
//!   (`setDelegate:`, `_WKInspectorDelegate`), whose `inspectorFrontendLoaded:` sends `detach` once
//!   the inspector's page has loaded (measured,
//!   `inspector_opens_for_one_view_and_never_for_a_private_one`). Closing the inspected view closes
//!   its inspector window.
//! - **What keeps a tab awake** (#114, `live_work`): `-[WKWebView _isPlayingAudio]` (observed: it changes
//!   as the page's sound starts and stops, the view hidden or not), `_displayCaptureState` (observed;
//!   the camera's and the microphone's are public) and `-[WKWebView _frames:]`, the tree of the page's
//!   frames, those of other sites too (`_WKFrameTreeNode`: `info`, `childFrames`). All three measured on
//!   macOS 27.2. `Capabilities::live_work` is `WKWebView` answering the three.
//! - **Mute Tab** (#6, `Effect::SetMuted`): `-[WKWebView _setPageMuted:]`, a set of bits
//!   (`_WKMediaMutedState`: 1 the page's sound, 2 its camera and microphone, 4 a shared screen), and
//!   `_mediaMutedState`, which reads it. Only the first bit is changed, the others are given back as
//!   they were. WebKit keeps the bits with the view, from one page to the next. `Capabilities::mute`
//!   is `WKWebView` answering both.
//!
#![allow(unsafe_code)]

use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject, Bool, NSObjectProtocol, Sel};
use objc2::{ClassType, msg_send, sel};
use objc2_foundation::{NSArray, NSInteger, NSString, NSUInteger};
use objc2_web_kit::{
    WKContentWorld, WKFrameInfo, WKPreferences, WKUserContentController, WKWebView,
};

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

/// Does this WebKit's `WKPreferences` have the picture-in-picture SPI (`allow_picture_in_picture`)?
/// Asked of the class, so it is known before any view is made (`Capabilities::pip`).
pub(crate) fn has_picture_in_picture() -> bool {
    WKPreferences::class().responds_to(sel!(_setAllowsPictureInPictureMediaPlayback:))
}

/// Lets pages of the views made with `prefs` use picture in picture:
/// `-[WKPreferences _setAllowsPictureInPictureMediaPlayback:]` with YES. `false` when this WebKit
/// lacks the selector (nothing is called).
pub(crate) fn allow_picture_in_picture(prefs: &WKPreferences) -> bool {
    if !prefs.respondsToSelector(sel!(_setAllowsPictureInPictureMediaPlayback:)) {
        return false;
    }
    // SAFETY: the object answers the selector (checked just above); it takes one `BOOL` and returns
    // nothing, on the main thread like every WebKit call here.
    unsafe {
        let () = msg_send![prefs, _setAllowsPictureInPictureMediaPlayback: Bool::YES];
    }
    true
}

/// Does `prefs` allow picture in picture now (`_allowsPictureInPictureMediaPlayback`)? `None` when
/// this WebKit has no such getter. For tests and diagnostics.
pub(crate) fn picture_in_picture_allowed(prefs: &WKPreferences) -> Option<bool> {
    if !prefs.respondsToSelector(sel!(_allowsPictureInPictureMediaPlayback)) {
        return None;
    }
    // SAFETY: the object answers the selector (checked just above); it takes no argument and
    // returns a `BOOL`, on the main thread.
    let allowed: Bool = unsafe { msg_send![prefs, _allowsPictureInPictureMediaPlayback] };
    Some(allowed.as_bool())
}

/// The property that says a page shares the screen.
pub(crate) const DISPLAY_CAPTURE: &str = "_displayCaptureState";

/// Does this WebKit say what a page is in the middle of (`live_work`)?
pub(crate) fn has_live_work() -> bool {
    let class = WKWebView::class();
    class.responds_to(sel!(_isPlayingAudio))
        && class.responds_to(sel!(_displayCaptureState))
        && class.responds_to(sel!(_frames:))
}

/// Is `web`'s page audible now?
pub(crate) fn plays_sound(web: &WKWebView) -> bool {
    web.respondsToSelector(sel!(_isPlayingAudio)) && {
        // SAFETY: the object answers the selector (checked just above); it takes no argument and
        // returns a `BOOL`, on the main thread like every WKWebView call.
        let on: Bool = unsafe { msg_send![web, _isPlayingAudio] };
        on.as_bool()
    }
}

/// The bit of `_WKMediaMutedState` that silences a page.
const SOUND_MUTED: NSUInteger = 1;

/// Can this WebKit silence a page (`set_muted`)?
pub(crate) fn can_mute() -> bool {
    let class = WKWebView::class();
    class.responds_to(sel!(_mediaMutedState)) && class.responds_to(sel!(_setPageMuted:))
}

/// What `web` has muted, as WebKit's bits. `None` when this WebKit cannot say.
fn muted_bits(web: &WKWebView) -> Option<NSUInteger> {
    web.respondsToSelector(sel!(_mediaMutedState)).then(|| {
        // SAFETY: the object answers the selector (checked just above); it takes no argument and
        // returns an `NSUInteger` option set, on the main thread like every WKWebView call.
        unsafe { msg_send![web, _mediaMutedState] }
    })
}

/// Silences `web`'s pages, or lets them be heard. `false` when this WebKit cannot (nothing is
/// called).
pub(crate) fn set_muted(web: &WKWebView, muted: bool) -> bool {
    let Some(now) = muted_bits(web).filter(|_| web.respondsToSelector(sel!(_setPageMuted:))) else {
        return false;
    };
    let bits = if muted {
        now | SOUND_MUTED
    } else {
        now & !SOUND_MUTED
    };
    // SAFETY: the object answers the selector (checked above); it takes one `NSUInteger` option set
    // and returns nothing, on the main thread.
    let () = unsafe { msg_send![web, _setPageMuted: bits] };
    true
}

/// Does `web`'s page share the screen or a window now?
pub(crate) fn captures_display(web: &WKWebView) -> bool {
    web.respondsToSelector(sel!(_displayCaptureState)) && {
        // SAFETY: as above, for `_displayCaptureState` (no argument, an `NSInteger` enum whose 0 is
        // "none").
        let state: NSInteger = unsafe { msg_send![web, _displayCaptureState] };
        state != 0
    }
}

/// Ends the screen or window `web`'s page captures, if this WebKit can.
pub(crate) fn stop_display_capture(web: &WKWebView) {
    if web.respondsToSelector(sel!(_setDisplayCaptureState:completionHandler:)) {
        let done = block2::RcBlock::new(|| {
            crate::wk::guard(|| {});
        });
        // SAFETY: the object answers the selector (just asked); it takes an `NSInteger` enum whose 0
        // is "none", which ends every display capture, and a block with no argument; main thread.
        let () =
            unsafe { msg_send![web, _setDisplayCaptureState: 0isize, completionHandler: &*done] };
    }
}

/// Tells `done` every frame of `web`'s page, the main one first. `None` when WebKit cannot say.
pub(crate) fn frames(web: &WKWebView, done: impl Fn(Option<Vec<Retained<WKFrameInfo>>>) + 'static) {
    if !web.respondsToSelector(sel!(_frames:)) {
        return done(None);
    }
    let block = block2::RcBlock::new(move |tree: *mut AnyObject| {
        crate::wk::guard(|| {
            let mut all = Vec::new();
            // SAFETY: WebKit passes an `_WKFrameTreeNode` or nil, alive for the call.
            let whole = unsafe { tree.as_ref() }.is_some_and(|main| add_frames(main, &mut all));
            done(whole.then_some(all));
        });
    });
    // SAFETY: the object answers the selector (checked above); its one argument is a block that takes
    // one object and returns nothing, which WebKit copies.
    unsafe { msg_send![web, _frames: &*block] }
}

/// Adds the frame of `node` and those in it. False when a node is not what it should be.
fn add_frames(node: &AnyObject, all: &mut Vec<Retained<WKFrameInfo>>) -> bool {
    let class = node.class();
    if !class.responds_to(sel!(info)) || !class.responds_to(sel!(childFrames)) {
        return false;
    }
    // SAFETY: the object answers both selectors (checked just above); neither takes an argument, and
    // each returns an object or nil.
    let (info, children): (Option<Retained<AnyObject>>, Option<Retained<AnyObject>>) =
        unsafe { (msg_send![node, info], msg_send![node, childFrames]) };
    let Some(Ok(info)) = info.map(Retained::downcast::<WKFrameInfo>) else {
        return false;
    };
    all.push(info);
    let Some(Ok(children)) = children.map(Retained::downcast::<NSArray>) else {
        return false;
    };
    children.iter().all(|child| add_frames(&child, all))
}

/// Does `web`'s page float a video now? The native view's own state, read without a script.
///
/// **Measured on macOS 27.2** (WindowServer test `pip_native_state_follows_the_window`):
/// `-[WKWebView _isPictureInPictureActive]` stays NO while a video floats that the DOM API floated
/// (`requestPictureInPicture()`, which is what Emblem and pages use), so it is only an extra positive
/// signal; the one that follows the window is `-[WKWebView _allMediaPresentationsClosed]`, YES with no
/// media presentation open, NO while a video floats (the view visible or hidden), YES again after it
/// leaves. A presentation is open for element fullscreen too, which `-[WKWebView _isInFullscreen]`
/// tells apart, so: floating = the direct getter says so, or a presentation is open and the view is
/// not in fullscreen. Each selector is asked with `respondsToSelector:` first; `None` when this
/// WebKit has neither of the first two, or only the direct one and it says NO (the engine then keeps
/// the flag as the page's events left it).
pub(crate) fn picture_in_picture_active(web: &WKWebView) -> Option<bool> {
    let direct = web
        .respondsToSelector(sel!(_isPictureInPictureActive))
        .then(|| {
            // SAFETY: the object answers the selector (checked just above); it takes no argument and
            // returns a `BOOL`, on the main thread like every WKWebView call.
            let on: Bool = unsafe { msg_send![web, _isPictureInPictureActive] };
            on.as_bool()
        });
    let closed = web
        .respondsToSelector(sel!(_allMediaPresentationsClosed))
        .then(|| {
            // SAFETY: as above, for `_allMediaPresentationsClosed` (no argument, a `BOOL`).
            let closed: Bool = unsafe { msg_send![web, _allMediaPresentationsClosed] };
            closed.as_bool()
        });
    if direct.is_none() && closed.is_none() {
        return None;
    }
    let fullscreen = if web.respondsToSelector(sel!(_isInFullscreen)) {
        // SAFETY: as above, for `_isInFullscreen` (no argument, a `BOOL`).
        let on: Bool = unsafe { msg_send![web, _isInFullscreen] };
        on.as_bool()
    } else {
        false
    };
    floating_from(direct, closed, fullscreen)
}

/// The answer of `picture_in_picture_active` from its three reads: the direct getter (`None` if
/// missing), whether every media presentation is closed (`None` if missing), and fullscreen.
/// The direct getter stays NO while a DOM-floated video floats, so its NO alone is no answer:
/// without the presentations getter only a YES is known (Task 14 M-2).
fn floating_from(direct: Option<bool>, closed: Option<bool>, fullscreen: bool) -> Option<bool> {
    if direct == Some(true) {
        return Some(true);
    }
    closed.map(|closed| !closed && !fullscreen)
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

/// The user's cascade level for a user style sheet (`_WKUserStyleLevelUser`): the person's own
/// rules, which beat the page's even when both say `!important`.
const STYLE_LEVEL_USER: isize = 0;

/// Does this WebKit have what a per-host user style sheet needs (`host_sheet`, `remove_sheet`)?
pub(crate) fn has_host_sheets() -> bool {
    AnyClass::get(c"_WKUserStyleSheet").is_some_and(|class| {
        class.responds_to(sel!(
            initWithSource:forWKWebView:forMainFrameOnly:includeMatchPatternStrings:excludeMatchPatternStrings:baseURL:level:contentWorld:
        ))
    }) && WKUserContentController::class().responds_to(sel!(_addUserStyleSheet:))
        && WKUserContentController::class().responds_to(sel!(_removeUserStyleSheet:))
}

/// The match pattern of the pages of `host`: any `http` or `https` page on exactly that host (any
/// port, any path; `www.` is another host). `None` for a host that is not letters, digits, dots
/// and hyphens (the Curtain keeps no other).
pub(crate) fn host_pattern(host: &str) -> Option<String> {
    emblem_domain::curtain::valid_host(host).then(|| format!("*://{host}/*"))
}

/// A user style sheet of `css` for the main frame of the pages of `host` (not yet on any
/// controller). `None` when this WebKit lacks the SPI or WebKit refuses it.
///
/// **The web view argument of the initializer is nil, on purpose.** Measured on this WebKit
/// (WindowServer tests `hidden_*`): a sheet made `forWKWebView: web` is on the controller but never
/// applies to the pages of a view whose process was set up with it (added before the view's first
/// load, or carried to a new content process by a navigation that swaps processes: the page is
/// shown with the element), while one made with nil applies to every page that matches its pattern,
/// early or late. The pattern, not the view, is what scopes it.
pub(crate) fn host_sheet(
    mtm: objc2::MainThreadMarker,
    css: &str,
    host: &str,
) -> Option<Retained<AnyObject>> {
    let class = AnyClass::get(c"_WKUserStyleSheet")?;
    if !has_host_sheets() {
        return None;
    }
    let pattern = NSString::from_str(&host_pattern(host)?);
    let includes = NSArray::from_slice(&[&*pattern]);
    let excludes: Retained<NSArray<NSString>> = NSArray::new();
    let source = NSString::from_str(css);
    // SAFETY: a live class method on the main thread.
    let world = unsafe { WKContentWorld::pageWorld(mtm) };
    // SAFETY: `alloc` on a class that exists, then the initializer it answers to (checked by
    // `has_host_sheets`): an `NSString`, a nil `WKWebView`, a `BOOL`, two `NSArray`s of `NSString`, a
    // nil base URL, an `NSInteger` level and a `WKContentWorld`; it returns the new object or nil.
    unsafe {
        let fresh: Allocated<AnyObject> = msg_send![class, alloc];
        msg_send![
            fresh,
            initWithSource: &*source,
            forWKWebView: std::ptr::null::<AnyObject>(),
            forMainFrameOnly: Bool::YES,
            includeMatchPatternStrings: &*includes,
            excludeMatchPatternStrings: &*excludes,
            baseURL: std::ptr::null::<AnyObject>(),
            level: STYLE_LEVEL_USER,
            contentWorld: &*world
        ]
    }
}

/// Adds `sheet` (from `host_sheet`) to `controller`.
pub(crate) fn add_sheet(controller: &WKUserContentController, sheet: &AnyObject) {
    // SAFETY: the controller answers the selector (`has_host_sheets` was true when the sheet was
    // made); it takes the sheet object and returns nothing; main thread.
    unsafe {
        let () = msg_send![controller, _addUserStyleSheet: sheet];
    }
}

/// Takes `sheet` off `controller` (one that is not on it is a no-op).
pub(crate) fn remove_sheet(controller: &WKUserContentController, sheet: &AnyObject) {
    if !controller.respondsToSelector(sel!(_removeUserStyleSheet:)) {
        return;
    }
    // SAFETY: the controller answers the selector (checked just above); it takes the sheet object
    // and returns nothing; main thread.
    unsafe {
        let () = msg_send![controller, _removeUserStyleSheet: sheet];
    }
}

/// `-[WKWebView _inspector]`'s selector name, and the `_WKInspector` methods `page.inspect` uses.
pub const INSPECTOR: &str = "_inspector";

/// What `page.inspect` asks of or sends to the `_WKInspector` (see the module docs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InspectorCall {
    IsVisible,
    Show,
    Close,
    ShowConsole,
    ToggleElementSelection,
    Detach,
}

impl InspectorCall {
    /// The selector.
    pub(crate) fn sel(self) -> Sel {
        match self {
            InspectorCall::IsVisible => sel!(isVisible),
            InspectorCall::Show => sel!(show),
            InspectorCall::Close => sel!(close),
            InspectorCall::ShowConsole => sel!(showConsole),
            InspectorCall::ToggleElementSelection => sel!(toggleElementSelection),
            InspectorCall::Detach => sel!(detach),
        }
    }
}

/// Does this WebKit's `WKWebView` have a Web Inspector (`_inspector`)? `Capabilities::inspector`.
pub(crate) fn has_inspector() -> bool {
    WKWebView::class().responds_to(sel!(_inspector))
}

/// `web`'s inspector object (`-[WKWebView _inspector]`), when this WebKit has one. WebKit makes it
/// on the first ask; the inspector's own process starts only when it is shown.
pub(crate) fn inspector(web: &WKWebView) -> Option<Retained<AnyObject>> {
    if !web.respondsToSelector(sel!(_inspector)) {
        return None;
    }
    // SAFETY: the object answers the selector (checked just above); it takes no argument and
    // returns an object or nil (retained by the view: `Retained` adds our own retain); main thread.
    unsafe { msg_send![web, _inspector] }
}

/// Asks `inspector` a `BOOL` getter with no argument (`isVisible`). `None` when it does not answer
/// the selector.
pub(crate) fn inspector_ask(inspector: &AnyObject, getter: InspectorCall) -> Option<bool> {
    let getter = getter.sel();
    // SAFETY: `respondsToSelector:` is NSObject's, which every inspector object is.
    let answers: Bool = unsafe { msg_send![inspector, respondsToSelector: getter] };
    if !answers.as_bool() {
        return None;
    }
    // SAFETY: the object answers the selector (checked just above); the getters passed here take
    // no argument and return a `BOOL`; main thread.
    let on: Bool = unsafe { objc2::runtime::MessageReceiver::send_message(inspector, getter, ()) };
    Some(on.as_bool())
}

/// Sends `inspector` an action with no argument and no answer (`show`, `close`, `showConsole`,
/// `toggleElementSelection`, `detach`). `false` when it does not answer the selector (nothing is
/// sent).
pub(crate) fn inspector_send(inspector: &AnyObject, action: InspectorCall) -> bool {
    let action = action.sel();
    // SAFETY: `respondsToSelector:` is NSObject's, which every inspector object is.
    let answers: Bool = unsafe { msg_send![inspector, respondsToSelector: action] };
    if !answers.as_bool() {
        return false;
    }
    // SAFETY: the object answers the selector (checked just above); the actions passed here take
    // no argument and return nothing; main thread.
    unsafe {
        let () = objc2::runtime::MessageReceiver::send_message(inspector, action, ());
    }
    true
}

/// Makes `delegate` the `_WKInspector`'s delegate (`setDelegate:`; WebKit keeps it weakly), when
/// the inspector answers it. `false` when it does not.
pub(crate) fn set_inspector_delegate(inspector: &AnyObject, delegate: &AnyObject) -> bool {
    // SAFETY: `respondsToSelector:` is NSObject's, which every inspector object is.
    let answers: Bool = unsafe { msg_send![inspector, respondsToSelector: sel!(setDelegate:)] };
    if !answers.as_bool() {
        return false;
    }
    // SAFETY: the object answers the selector (checked just above); it takes one object (an
    // `id<_WKInspectorDelegate>`, which answers the optional method it calls) and returns nothing;
    // main thread.
    unsafe {
        let () = msg_send![inspector, setDelegate: delegate];
    }
    true
}

/// Turns developer extras (what the inspector needs to attach) on or off for `web`'s page:
/// `-[WKPreferences _setDeveloperExtrasEnabled:]` on the view's own preferences. `false` when this
/// WebKit lacks it (nothing is called).
pub(crate) fn developer_extras(web: &WKWebView, on: bool) -> bool {
    // SAFETY: property reads of a live view on the main thread.
    let prefs = unsafe { web.configuration().preferences() };
    if !prefs.respondsToSelector(sel!(_setDeveloperExtrasEnabled:)) {
        return false;
    }
    // SAFETY: the object answers the selector (checked just above); it takes one `BOOL` and returns
    // nothing; main thread.
    unsafe {
        let () = msg_send![&prefs, _setDeveloperExtrasEnabled: Bool::new(on)];
    }
    true
}

/// Are developer extras on for `web` (`_developerExtrasEnabled`)? `None` without the getter. For
/// tests.
pub fn developer_extras_on(web: &WKWebView) -> Option<bool> {
    // SAFETY: property reads of a live view on the main thread.
    let prefs = unsafe { web.configuration().preferences() };
    if !prefs.respondsToSelector(sel!(_developerExtrasEnabled)) {
        return None;
    }
    // SAFETY: the object answers the selector (checked just above); no argument, a `BOOL`.
    let on: Bool = unsafe { msg_send![&prefs, _developerExtrasEnabled] };
    Some(on.as_bool())
}

#[cfg(test)]
mod tests {
    use super::floating_from;

    /// Task 14 M-2: without `_allMediaPresentationsClosed`, the direct getter's NO says nothing
    /// (it stays NO while a DOM-floated video floats), so the answer is `None` (the flag decides),
    /// never `Some(false)` (which would let the sleeper kill a floating video).
    #[test]
    fn without_the_presentations_getter_a_direct_no_is_no_answer() {
        assert_eq!(floating_from(Some(false), None, false), None);
        assert_eq!(floating_from(Some(false), None, true), None);
        // A direct YES is enough on its own.
        assert_eq!(floating_from(Some(true), None, false), Some(true));
        assert_eq!(floating_from(Some(true), Some(true), false), Some(true));
        // The presentations getter decides, fullscreen telling element fullscreen apart.
        assert_eq!(floating_from(Some(false), Some(false), false), Some(true));
        assert_eq!(floating_from(None, Some(false), false), Some(true));
        assert_eq!(floating_from(None, Some(false), true), Some(false));
        assert_eq!(floating_from(None, Some(true), false), Some(false));
        assert_eq!(floating_from(Some(false), Some(true), false), Some(false));
        // Neither getter: no answer.
        assert_eq!(floating_from(None, None, false), None);
    }
}
