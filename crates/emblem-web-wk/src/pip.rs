//! Picture in picture (F9, `Effect::PictureInPicture`): float the largest playing video of a page,
//! or put the floating one back.
//!
//! # The script (`PIP_SCRIPT`)
//!
//! One function body, run with `callAsyncJavaScript` in the isolated world (`eval::WORLD_NAME`) of
//! the tab's main frame **once per request**: never installed at document start, nothing in a page
//! that is not being asked. The one argument is `onlyStart`, a boolean.
//!
//! - **Which video.** The first `MAX_VIDEOS` (200) `<video>` elements of the main document, in
//!   document order, by index of the live collection (a page with 100,000 of them is never walked
//!   whole). A video is a candidate if it is not paused, not ended, has `readyState >= 2` and a
//!   non-zero `videoWidth`, and does not have `disablePictureInPicture`. The largest by
//!   `getBoundingClientRect()` area wins; a tie goes to the earlier one. A video with no box
//!   (`display: none`, zero width or height, a size that is not a finite positive number) is not a
//!   candidate: choosing it would leave the request hanging until its timeout. (`visibility: hidden`
//!   still has a box and stays one.) **Limits:** only the main
//!   frame is searched (a video in a cross-origin iframe, where many embeds live, is not found:
//!   the answer is `none`), and open shadow roots are not entered.
//! - **Toggle.** If a video floats already (`document.pictureInPictureElement`) and the request is
//!   not `onlyStart`, it is put back (`document.exitPictureInPicture()`) and the answer is
//!   `stopped`. With `onlyStart` (`float_on_leave`) nothing is ever stopped: a video that floats
//!   already is only watched (below) and the answer is `started`. Otherwise the chosen video is
//!   asked to float (`requestPictureInPicture()`, called in the first turn of the script, before
//!   any `await`, so any user activation WebKit gives the native call is still in force): `started`;
//!   no candidate: `none`; the request rejected: `denied`; anything thrown: `error`.
//! - **Five words, nothing else.** The script's whole result is one of `started`, `stopped`,
//!   `none`, `denied`, `error`, all of it inside `try`/`catch` so it never throws. The result is read
//!   back with `text::text_of` (never `to_string()`, which aborts a debug build on half a surrogate
//!   pair) at most `MAX_WORD_UNITS` long and turned into a `PipAnswer` by
//!   `PipAnswer::from_word`, where every other string, an error, or no result at all is `error`
//!   (R5: no page-supplied string is copied or shown).
//! - **What it leaves.** No global, no element, no style. After a `started` it leaves exactly one
//!   `leavepictureinpicture` listener on that video, which posts `{pip: false}` to the message
//!   handler below when the video leaves picture in picture (the person closed the floating window,
//!   pressed ⇧⌘P again, or the page took it out), and removes itself when it fires. A request to a
//!   video that floats already takes the previous listener off before it adds its own (kept on the
//!   video's wrapper in the isolated world, `__emblemPipLeft`, which the page cannot see), so a video
//!   has one listener however often it is asked (Task 17 fix round 1). It ignores events
//!   that arrive while `document.pictureInPictureElement` is still that video (a page can dispatch
//!   one: it neither reports nor uses the listener up; `isTrusted` cannot be the test, because
//!   WebKit's own leave events are not trusted: measured, `isTrusted` is false for the real
//!   `enterpictureinpicture` and `leavepictureinpicture`). **A page can still swallow the real
//!   event** (a capture-phase `stopImmediatePropagation` on `window` runs before a listener on the
//!   video), so the engine does not rest on it: the native view's own state
//!   (`spi::picture_in_picture_active`, `WebEngine::pip_active`) is asked before the sleeper runs.
//!
//! # The gesture question (measured, not assumed)
//!
//! `requestPictureInPicture()` needs user activation in the document. Whether a call that comes
//! from `callAsyncJavaScript` / `evaluateJavaScript` in the isolated world, with **no prior gesture
//! on the page**, is accepted was measured in WindowServer tests `pip_gesture_question` and
//! `pip_starts_for_playing_video` against a real `WKWebView` (macOS 27.2): see the devlog and
//! the task report for the result and the control (the same call from the page's own world with no
//! gesture is rejected). The float-on-leave path relies on the same behaviour.
//!
//! # The message handler (`HANDLER_NAME`, the isolated world only)
//!
//! `emblemPip` is added to the isolated world only (`addScriptMessageHandler:contentWorld:name:`),
//! so the page's own scripts cannot call it (`page_cannot_post_to_pip_handler`). Its callback runs
//! inside `wk::guard` (R5) and takes one shape only: a dictionary with exactly one entry, `pip`,
//! that is a real boolean (one of the two `CFBoolean` objects a JavaScript `true` or `false`
//! becomes; the numbers 1 and 0 are not). Anything else (a string, an array, a number, a
//! dictionary with other or more entries, a `pip` that is not a boolean) is dropped without being
//! copied (`pip_handler_checks_shape`). It becomes `WebEvent::PipChanged {tab, active}` for the view
//! that posted.

#![allow(unsafe_code)]

use block2::RcBlock;
use emblem_engine::{PipAnswer, WebEvent};
use emblem_primitives::ReplyId;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_foundation::{NSDictionary, NSError, NSNumber, NSString};
use objc2_web_kit::{
    WKContentWorld, WKScriptMessage, WKScriptMessageHandler, WKUserContentController, WKWebView,
};

use crate::delegates::Delegate;
use crate::{text, wk};

/// The name of the script message handler (in the isolated world only).
pub const HANDLER_NAME: &str = "emblemPip";

/// The most `<video>` elements the script looks at.
pub const MAX_VIDEOS: usize = 200;

/// The longest result the web engine reads back, in UTF-16 units: the longest word is 7.
pub(crate) const MAX_WORD_UNITS: usize = 16;

/// The request, a function body for `callAsyncJavaScript` (argument `onlyStart`), answering one of
/// five words (see the module docs).
pub(crate) const PIP_SCRIPT: &str = r#"
const MAX_VIDEOS = 200;
const post = (m) => {
  try { window.webkit.messageHandlers.emblemPip.postMessage(m); } catch (e) {}
};
const watch = (v) => {
  try {
    // One-shot by hand, not by the `once` option. WebKit's own `leavepictureinpicture` events are not
    // marked trusted (measured), so that flag cannot tell a real leave from a forged one; the document can: it
    // clears `pictureInPictureElement` BEFORE it fires the real event, so an event that arrives while
    // the document still says this video floats is a forgery. It is ignored and does not use the
    // listener up, so a forged leave neither reports nor hides the real one.
    // One listener a video, however often it is asked (a start-only request to a video that floats
    // watches it again): the previous one is taken off first. It is kept on the video's wrapper in
    // this isolated world, which the page cannot see, and goes when the leave is reported.
    if (v.__emblemPipLeft) { v.removeEventListener('leavepictureinpicture', v.__emblemPipLeft); }
    const left = () => {
      if (document.pictureInPictureElement === v) { return; }
      v.removeEventListener('leavepictureinpicture', left);
      delete v.__emblemPipLeft;
      post({ pip: false });
    };
    v.__emblemPipLeft = left;
    v.addEventListener('leavepictureinpicture', left);
  } catch (e) {}
};
try {
  const floating = document.pictureInPictureElement;
  if (floating) {
    if (!onlyStart) {
      try { await document.exitPictureInPicture(); } catch (e) { return 'error'; }
      return 'stopped';
    }
    watch(floating);
    return 'started';
  }
  const videos = document.getElementsByTagName('video');
  let best = null, bestArea = 0;
  for (let i = 0; i < MAX_VIDEOS; i++) {
    const v = videos[i];
    if (!v) { break; }
    if (v.paused || v.ended || v.readyState < 2 || !v.videoWidth || v.disablePictureInPicture) { continue; }
    const r = v.getBoundingClientRect();
    const area = r.width * r.height;
    // A video with no box (display:none, zero width or height) cannot float; nor can a size that is
    // not a finite positive number. It is skipped, not chosen: the request would hang.
    if (!(r.width > 0 && r.height > 0 && Number.isFinite(area))) { continue; }
    if (area > bestArea) { best = v; bestArea = area; }
  }
  if (!best) { return 'none'; }
  let request;
  try { request = best.requestPictureInPicture(); } catch (e) { return 'error'; }
  try { await request; } catch (e) { return 'denied'; }
  watch(best);
  return 'started';
} catch (e) {
  return 'error';
}
"#;

/// The answer a script result is: its text at most `MAX_WORD_UNITS` long through `text_of`, then
/// `PipAnswer::from_word`; anything that is not a string, or is too long, is `Error`.
pub(crate) fn answer_of(result: Option<&AnyObject>) -> PipAnswer {
    result
        .and_then(|r| r.downcast_ref::<NSString>())
        .and_then(|s| text::text_of(s, MAX_WORD_UNITS))
        .map_or(PipAnswer::Error, |word| PipAnswer::from_word(&word))
}

/// Runs the request in `web`'s main frame, in `world`; the answer goes to `events` as
/// `WebEvent::PipResult` carrying `reply`. A script that cannot run is `error`.
pub(crate) fn request(
    web: &WKWebView,
    world: &WKContentWorld,
    only_start: bool,
    reply: ReplyId,
    events: crate::Events,
) {
    let done = RcBlock::new(move |result: *mut AnyObject, error: *mut NSError| {
        wk::guard(|| {
            let answer = if error.is_null() {
                // SAFETY: WebKit passes a valid object or nil, alive for the call.
                answer_of(unsafe { result.as_ref() })
            } else {
                PipAnswer::Error
            };
            events(WebEvent::PipResult { reply, answer });
        });
    });
    let only = NSNumber::new_bool(only_start);
    let keys = [&*NSString::from_str("onlyStart")];
    let values: [&AnyObject; 1] = [&only];
    let arguments: Retained<NSDictionary<NSString, AnyObject>> =
        NSDictionary::from_slices(&keys, &values);
    // SAFETY: `web`, the script, the arguments (one number, which WebKit takes), `world` and the
    // handler are live; a nil frame is the main frame; WebKit copies the handler and calls it once,
    // on the main thread.
    unsafe {
        web.callAsyncJavaScript_arguments_inFrame_inContentWorld_completionHandler(
            &NSString::from_str(PIP_SCRIPT),
            Some(&arguments),
            None,
            world,
            Some(&done),
        );
    }
}

/// What a message from the page's `emblemPip` handler says, once checked: `Some(active)` for a
/// dictionary of exactly one entry, `pip`, that is a real boolean (the `CFBoolean` singleton: the
/// numbers 1 and 0 are not); `None` for anything else. Nothing of a string is copied.
pub(crate) fn read_message(body: &AnyObject) -> Option<bool> {
    let dict = body.downcast_ref::<NSDictionary>()?;
    if dict.count() != 1 {
        return None;
    }
    let key = NSString::from_str("pip");
    // SAFETY: `dict` is a live NSDictionary (checked above); `objectForKey:` takes an object and
    // answers an object or nil.
    let value: Option<Retained<AnyObject>> = unsafe { msg_send![dict, objectForKey: &*key] };
    let value = value?;
    let number = value.downcast_ref::<NSNumber>()?;
    // A JavaScript boolean arrives as one of the two `CFBoolean` objects, which `numberWithBool:`
    // answers too: compared by identity, so 1, 0, 0.5, 1.0 and NaN are none of them.
    if std::ptr::eq(number, &*NSNumber::new_bool(true)) {
        Some(true)
    } else if std::ptr::eq(number, &*NSNumber::new_bool(false)) {
        Some(false)
    } else {
        None
    }
}

define_class!(
    // SAFETY: NSObject is a valid superclass with no subclassing rules; no ivars; main thread
    // only. The protocol method has the exact signature WebKit declares.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "EmblemWkPipHandler"]
    pub(crate) struct PipHandler;

    // SAFETY: NSObjectProtocol has no requirements beyond being an NSObject.
    unsafe impl NSObjectProtocol for PipHandler {}

    // SAFETY: matches `WKScriptMessageHandler`'s declaration (objc2-web-kit's).
    unsafe impl WKScriptMessageHandler for PipHandler {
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
                let Some(delegate) = delegate
                    .as_deref()
                    .and_then(|d| AsRef::<AnyObject>::as_ref(d).downcast_ref::<Delegate>())
                else {
                    return;
                };
                // SAFETY: a property read of a live message on the main thread.
                let body = unsafe { message.body() };
                if let Some(active) = read_message(&body) {
                    delegate.pip_changed(active);
                }
            });
        }
    }
);

impl PipHandler {
    pub(crate) fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: NSObject's `init` on a freshly allocated object.
        unsafe { msg_send![super(this), init] }
    }
}

/// Puts the handler in `controller`, under `HANDLER_NAME` in `world`. Once per controller: WebKit
/// throws if a name is added twice, so a configuration WebKit hands over for a new window (which
/// shares its opener's controller) is never given it again. No script is added: the request is run
/// only when asked.
pub(crate) fn install(
    controller: &WKUserContentController,
    handler: &PipHandler,
    world: &WKContentWorld,
) {
    let handler = objc2::runtime::ProtocolObject::from_ref(handler);
    // SAFETY: live objects on the main thread; the name is added to this controller only here,
    // once, when its configuration is made (`WkEngine::make_view`).
    unsafe {
        controller.addScriptMessageHandler_contentWorld_name(
            handler,
            world,
            &NSString::from_str(HANDLER_NAME),
        );
    }
}

#[cfg(test)]
mod tests {
    use std::ptr::NonNull;

    use super::*;

    /// An `NSString` of exactly these UTF-16 units (which may be invalid).
    fn ns(units: &[u16]) -> Retained<NSString> {
        // SAFETY: the pointer is to `units.len()` initialised `u16`s, alive for the call, which copies
        // them.
        unsafe {
            NSString::stringWithCharacters_length(NonNull::from(units).cast::<u16>(), units.len())
        }
    }

    #[test]
    fn the_script_is_a_request_with_the_five_words_and_the_caps() {
        // The words it can answer, exactly these.
        let mut words: Vec<&str> = PIP_SCRIPT
            .split("return '")
            .skip(1)
            .filter_map(|rest| rest.split('\'').next())
            .collect();
        words.sort_unstable();
        words.dedup();
        assert_eq!(words, ["denied", "error", "none", "started", "stopped"]);
        for word in &words {
            assert!(PipAnswer::from_word(word).word() == *word, "{word}");
        }
        // The caps and the rules of the choice.
        assert!(PIP_SCRIPT.contains(&format!("MAX_VIDEOS = {MAX_VIDEOS}")));
        assert!(PIP_SCRIPT.contains(
            "v.paused || v.ended || v.readyState < 2 || !v.videoWidth || v.disablePictureInPicture"
        ));
        assert!(PIP_SCRIPT.contains("getBoundingClientRect()"));
        // A video with no box (or no finite positive size) is skipped, not chosen.
        assert!(PIP_SCRIPT.contains(
            "if (!(r.width > 0 && r.height > 0 && Number.isFinite(area))) { continue; }"
        ));
        assert!(PIP_SCRIPT.contains("bestArea = 0;"));
        // A strict `>` so a tie goes to the earlier video in document order.
        assert!(PIP_SCRIPT.contains("if (area > bestArea)"));
        // The request is in the first turn: nothing is awaited between the choice of the video and
        // the call (any activation WebKit gives the native call is still in force), and the only
        // other `await` is the stop branch's, before the choice.
        let search = PIP_SCRIPT.find("const videos").unwrap();
        let request = PIP_SCRIPT.find("best.requestPictureInPicture()").unwrap();
        assert!(!PIP_SCRIPT[search..request].contains("await"));
        assert_eq!(
            PIP_SCRIPT.matches("await ").count(),
            2,
            "exit, and the request's promise"
        );
        assert!(
            PIP_SCRIPT
                .find("await document.exitPictureInPicture()")
                .unwrap()
                < search
        );
        // Only start never stops.
        assert!(PIP_SCRIPT.contains("if (!onlyStart)"));
    }

    #[test]
    fn the_script_leaves_nothing_behind_and_calls_only_its_own_handler() {
        for forbidden in [
            "window.__",
            "globalThis",
            "createElement",
            "appendChild",
            "innerHTML",
            "setAttribute",
            "style",
            "setTimeout",
            "setInterval",
            "requestAnimationFrame",
            "fetch(",
            "XMLHttpRequest",
            "eval(",
            "Function(",
            "location",
            "sendBeacon",
            "WebSocket",
            "document.write",
        ] {
            assert!(!PIP_SCRIPT.contains(forbidden), "{forbidden}");
        }
        // Declarations are all `const` or `let` in the function body: no implicit global.
        assert!(!PIP_SCRIPT.contains("var "));
        // One listener, one-shot by hand (an untrusted event neither reports nor uses it up), and the
        // one message it posts.
        assert_eq!(PIP_SCRIPT.matches("addEventListener(").count(), 1);
        // Taken off when it reports, and (Task 17 fix round 1) before a video is watched again, so a
        // video has one listener however often it is asked.
        assert_eq!(PIP_SCRIPT.matches("removeEventListener(").count(), 2);
        assert!(PIP_SCRIPT.contains(
            "if (v.__emblemPipLeft) { v.removeEventListener('leavepictureinpicture', v.__emblemPipLeft); }"
        ));
        assert!(PIP_SCRIPT.contains("if (document.pictureInPictureElement === v) { return; }"));
        // `isTrusted` is false for WebKit's own leave events: testing it would drop every real one.
        assert!(!PIP_SCRIPT.contains("isTrusted"));
        assert!(!PIP_SCRIPT.contains("once:"));
        assert!(PIP_SCRIPT.contains("leavepictureinpicture"));
        assert_eq!(PIP_SCRIPT.matches("postMessage(").count(), 1);
        assert!(PIP_SCRIPT.contains(&format!("messageHandlers.{HANDLER_NAME}.postMessage")));
        assert!(PIP_SCRIPT.contains("post({ pip: false })"));
    }

    #[test]
    fn a_result_is_one_of_five_words_and_anything_else_is_an_error() {
        let word = |s: &str| answer_of(Some(&*ns(&s.encode_utf16().collect::<Vec<u16>>())));
        assert_eq!(word("started"), PipAnswer::Started);
        assert_eq!(word("stopped"), PipAnswer::Stopped);
        assert_eq!(word("none"), PipAnswer::NoVideo);
        assert_eq!(word("denied"), PipAnswer::Denied);
        assert_eq!(word("error"), PipAnswer::Error);
        for odd in ["", "Started", "started ", "yes", "<b>", "!too-large"] {
            assert_eq!(word(odd), PipAnswer::Error, "{odd:?}");
        }
        // Too long to be a word: refused before it is copied (a megabyte of `started`).
        let long: Vec<u16> = "started".repeat(150_000).encode_utf16().collect();
        assert_eq!(answer_of(Some(&*ns(&long))), PipAnswer::Error);
        // A page's half of a surrogate pair does not abort a debug build, and is not a word.
        for lone in [
            &[0xd83d_u16][..],
            &[0x73, 0xd83d],
            &[0xde00, 0x6e],
            &[0xd83d, 0xd83d],
        ] {
            assert_eq!(answer_of(Some(&*ns(lone))), PipAnswer::Error, "{lone:x?}");
        }
        // No result, or a result that is not a string (a number, a dictionary): an error.
        assert_eq!(answer_of(None), PipAnswer::Error);
        let n = NSNumber::new_i32(1);
        assert_eq!(answer_of(Some(&n)), PipAnswer::Error);
        let d = NSDictionary::from_slices(
            &[&*NSString::from_str("k")],
            &[&*NSString::from_str("started")],
        );
        assert_eq!(answer_of(Some(&d)), PipAnswer::Error);
    }

    #[test]
    fn a_message_is_one_entry_that_is_a_real_boolean_and_nothing_else_counts() {
        let key = NSString::from_str("pip");
        let one = |value: &AnyObject| {
            let d = NSDictionary::from_slices(&[&*key], &[value]);
            read_message(&d)
        };
        // The two booleans (the `CFBoolean` objects a JavaScript `true` and `false` become).
        assert_eq!(one(&NSNumber::new_bool(true)), Some(true));
        assert_eq!(one(&NSNumber::new_bool(false)), Some(false));
        // Not a boolean: the numbers 1 and 0 (a boolean is not a number here), 2, -1, 0.5, 1.0, NaN,
        // a string (a lone surrogate included: it is never read), an array, a dictionary, nothing.
        for number in [
            NSNumber::new_i32(1),
            NSNumber::new_i32(0),
            NSNumber::new_i64(1),
            NSNumber::new_i8(1),
            NSNumber::new_u8(0),
            NSNumber::new_i32(2),
            NSNumber::new_i32(-1),
            NSNumber::new_f64(0.5),
            NSNumber::new_f64(1.0),
            NSNumber::new_f64(0.0),
            NSNumber::new_f64(f64::NAN),
        ] {
            assert_eq!(one(&number), None, "{number:?}");
        }
        assert_eq!(one(&NSString::from_str("false")), None);
        assert_eq!(one(&ns(&[0xd83d])), None);
        assert_eq!(
            one(&objc2_foundation::NSArray::from_slice(&[
                &*NSNumber::new_bool(true)
            ])),
            None
        );
        assert_eq!(one(&NSDictionary::<NSString, NSString>::new()), None);
        // A dictionary without `pip`, or with `pip` among other entries, or empty.
        let other = NSString::from_str("other");
        let t = NSNumber::new_bool(true);
        let d = NSDictionary::from_slices(&[&*other], &[&*t]);
        assert_eq!(read_message(&d), None);
        let two = NSDictionary::from_slices(&[&*key, &*other], &[&*t, &*t]);
        assert_eq!(read_message(&two), None, "an extra entry is refused");
        let none = NSDictionary::<NSString, NSNumber>::new();
        assert_eq!(read_message(&none), None);
        // Not a dictionary at all.
        assert_eq!(read_message(&NSString::from_str("pip")), None);
        assert_eq!(read_message(&NSNumber::new_bool(true)), None);
    }
}
