//! What a page is in the middle of (#114, `Capabilities::live_work`), so that its tab stays awake.
//!
//! - **Sound, camera, microphone, a shared screen:** WebKit says when they start and stop. The
//!   view's delegate observes the properties of `watched` (KVO) and sends `WebEvent::Sound` and
//!   `WebEvent::Capturing`. No page is asked and nothing polls. A device the page has muted still
//!   counts: it is still the page's.
//! - **A video the page floats:** the view's own state (`spi::picture_in_picture_active`), read with
//!   the answer below, and again by the sleeper (`WebEngine::pip_active`).
//! - **Text typed and not sent** (`Effect::AskLiveWork`): WebKit has no API for it, so every frame of
//!   the page (`spi::frames`, those of other sites too) is asked, once, by the engine's
//!   `LIVE_WORK_SCRIPT` in the isolated world. A frame answers with one of four fixed words. Nothing
//!   of the text leaves the page, and nothing is written or logged.
//!
//! A page that cannot be asked is not known to be idle: after `TRIES` the answer is "it has text". A
//! page that hangs never answers, and stays held (`Hold::asking`). A question keeps no view alive.

#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use emblem_domain::InUse;
use emblem_engine::WebEvent;
use emblem_engine::cmds::{LIVE_WORK_SCRIPT, LIVE_WORK_WORD_UNITS, LiveWorkAnswer};
use emblem_primitives::{ReplyId, TabId};
use objc2::rc::{Retained, Weak};
use objc2_web_kit::{WKContentWorld, WKMediaCaptureState, WKWebView};

use crate::agent_frames::{MAX_FRAMES_PER_TAB, eval_in_frame};
use crate::agent_input::after_ms;
use crate::spi;

/// How often a page is asked before it counts as holding something, and the pause between: a frame
/// that goes while it is asked cannot answer.
const TRIES: u32 = 3;
const TRY_AGAIN_MS: u64 = 400;

/// The property that says a page is audible.
pub(crate) const SOUND: &str = "_isPlayingAudio";
/// The properties that say what a page captures.
const CAPTURES: [&str; 3] = [
    "cameraCaptureState",
    "microphoneCaptureState",
    spi::DISPLAY_CAPTURE,
];

/// The properties of a page view that its delegate observes. The same list every time, so what was
/// added is what is taken off.
pub(crate) fn watched() -> impl Iterator<Item = &'static str> {
    std::iter::once(SOUND)
        .chain(CAPTURES)
        .filter(|_| spi::has_live_work())
}

/// Does `key` say what the page captures?
pub(crate) fn is_capture(key: &str) -> bool {
    CAPTURES.contains(&key)
}

/// What `web`'s page captures now.
pub(crate) fn in_use(web: &WKWebView) -> InUse {
    // SAFETY: property reads of a live view on the main thread.
    let (camera, microphone) = unsafe { (web.cameraCaptureState(), web.microphoneCaptureState()) };
    InUse {
        camera: camera != WKMediaCaptureState::None,
        microphone: microphone != WKMediaCaptureState::None,
        screen: spi::captures_display(web),
    }
}

/// `Effect::StopCapture`: ends every capture of `web`'s page, which sees its tracks end.
pub(crate) fn stop_capture(web: &WKWebView) {
    // SAFETY: calls on a live view on the main thread; a nil handler is allowed.
    unsafe {
        web.setCameraCaptureState_completionHandler(WKMediaCaptureState::None, None);
        web.setMicrophoneCaptureState_completionHandler(WKMediaCaptureState::None, None);
    }
    spi::stop_display_capture(web);
}

type Done = Box<dyn FnOnce(Option<LiveWorkAnswer>)>;

/// The frames of one question.
struct Round {
    /// How many have not answered.
    left: Cell<usize>,
    /// One could not be asked.
    unsure: Cell<bool>,
    answer: Cell<LiveWorkAnswer>,
    done: RefCell<Option<Done>>,
}

impl Round {
    fn new(frames: usize, done: Done) -> Round {
        Round {
            left: Cell::new(frames),
            unsure: Cell::new(false),
            answer: Cell::default(),
            done: RefCell::new(Some(done)),
        }
    }

    /// One frame's word, or why there is none.
    fn said(&self, word: Result<String, String>) {
        match word.ok().as_deref().and_then(LiveWorkAnswer::from_word) {
            Some(said) => self.answer.set(self.answer.get().and(said)),
            None => self.unsure.set(true),
        }
        self.left.set(self.left.get().saturating_sub(1));
        if self.left.get() > 0 {
            return;
        }
        let done = self.done.try_borrow_mut().ok().and_then(|mut d| d.take());
        if let Some(done) = done {
            let answer = self.answer.get();
            // One frame with text settles it, whatever the others could not say.
            done((!self.unsure.get() || answer.text).then_some(answer));
        }
    }
}

/// Asks the page of `web`, once.
fn ask_once(web: &WKWebView, world: &Retained<WKContentWorld>, done: Done) {
    let (view, world) = (Weak::new(web), world.clone());
    let done = Cell::new(Some(done));
    spi::frames(web, move |frames| {
        let Some(done) = done.take() else { return };
        // More frames than are looked at: what is in the rest is not known.
        let frames = frames.filter(|f| (1..=MAX_FRAMES_PER_TAB).contains(&f.len()));
        let (Some(web), Some(frames)) = (view.load(), frames) else {
            return done(None);
        };
        let round = Rc::new(Round::new(frames.len(), done));
        for frame in &frames {
            let round = Rc::clone(&round);
            eval_in_frame(
                &web,
                &world,
                Some(frame),
                LIVE_WORK_SCRIPT,
                LIVE_WORK_WORD_UNITS,
                move |word| round.said(word),
            );
        }
    });
}

/// Asks, and again while it could not be asked. Nothing more once the view is gone.
fn ask_again(view: Weak<WKWebView>, world: Retained<WKContentWorld>, tries: u32, done: Done) {
    let Some(web) = view.load() else { return };
    let next = world.clone();
    ask_once(
        &web,
        &world,
        Box::new(move |answer| {
            let left = tries.saturating_sub(1);
            if answer.is_some() || left == 0 {
                return done(answer);
            }
            after_ms(TRY_AGAIN_MS, move || ask_again(view, next, left, done));
        }),
    );
}

/// `Effect::AskLiveWork`: asks the page of `web`, the view of `tab`, and sends `WebEvent::LiveWork`.
pub(crate) fn ask(
    web: &WKWebView,
    world: &Retained<WKContentWorld>,
    tab: TabId,
    ask: ReplyId,
    events: crate::Events,
) {
    let view = Weak::new(web);
    let done = Box::new(move |answer: Option<LiveWorkAnswer>| {
        let Some(web) = view.load() else { return };
        // Could not find out: treated as text that would be lost.
        let (text, floats) = answer.map_or((true, false), |a| (a.text, a.floats));
        let floats = floats || spi::picture_in_picture_active(&web) == Some(true);
        events(WebEvent::LiveWork {
            tab,
            ask,
            text,
            floats,
        });
    });
    ask_again(Weak::new(web), world.clone(), TRIES, done);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told(words: &[Result<&str, &str>]) -> Option<Option<LiveWorkAnswer>> {
        let heard = Rc::new(Cell::new(None));
        let to = Rc::clone(&heard);
        let round = Round::new(words.len(), Box::new(move |a| to.set(Some(a))));
        for (i, word) in words.iter().enumerate() {
            assert!(heard.get().is_none(), "answered after {i} frames");
            round.said(word.map(str::to_owned).map_err(str::to_owned));
        }
        heard.get()
    }

    #[test]
    fn a_page_is_what_all_its_frames_say() {
        let is = |text, floats| Some(Some(LiveWorkAnswer { text, floats }));
        assert_eq!(told(&[Ok("none")]), is(false, false));
        assert_eq!(told(&[Ok("none"), Ok("text"), Ok("none")]), is(true, false));
        assert_eq!(told(&[Ok("floats"), Ok("text")]), is(true, true));
        // A frame that could not be asked: not known, unless another one has text.
        assert_eq!(told(&[Ok("none"), Err("gone")]), Some(None));
        assert_eq!(told(&[Ok("floats"), Err("gone")]), Some(None));
        assert_eq!(told(&[Err("gone"), Ok("text")]), is(true, false));
        assert_eq!(told(&[Ok("what I typed")]), Some(None));
    }
}
